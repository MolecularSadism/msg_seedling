//! Generic, category-agnostic fade-in/fade-out for any sample entity.
//!
//! Add [`FadeInAudio`]/[`FadeOutAudio`] to an entity that carries seedling's
//! `SampleEffects` (any entity spawned via [`crate::PlayAudio`], or a bare
//! `commands.spawn((SamplePlayer::new(..), sample_effects![VolumeNode::..]))`)
//! to smoothly ramp its `VolumeNode` on the audio thread instead of snapping
//! it. [`virtual_queue`](crate::virtual_queue) builds its crossfades directly
//! on these two components.

use core::time::Duration;

use bevy::prelude::*;
use bevy_seedling::prelude::*;

use crate::baseline::{BaseVolume, sanitize_weight};

/// How long past its duration an untriggered fade-out waits for its
/// `SampleEffects` to resolve before completing without a ramp.
const UNRESOLVED_EFFECTS_GRACE: Duration = Duration::from_millis(500);

/// Fades an entity's `VolumeNode` in from silence to a target volume.
///
/// Removes itself once the fade has been handed to the audio thread — it
/// does not track completion, since the audio thread owns the ramp from
/// there. Retries every frame until the entity's `SampleEffects` resolve a
/// `VolumeNode`, so it is safe to insert in the same command batch as the
/// `SamplePlayer` it targets, even though seedling's pool machinery attaches
/// effects one frame later.
#[derive(Component, Reflect, Debug, Clone)]
#[reflect(Component)]
pub struct FadeInAudio {
    /// Duration of the fade.
    pub duration: Duration,
    /// Target linear volume to fade to.
    pub target_volume: f32,
}

impl FadeInAudio {
    /// Creates a fade-in to `target_volume` over `duration`.
    ///
    /// The target is sanitized like every weight — non-finite becomes `0.0`,
    /// negative clamps to `0.0` — but not capped at unity: a sound's own trim
    /// may lift it above `1.0`, and a fade must land where the sound belongs.
    #[must_use]
    pub fn new(duration: Duration, target_volume: f32) -> Self {
        Self {
            duration,
            target_volume: sanitize_weight(target_volume),
        }
    }
}

/// Fades an entity's `VolumeNode` out to silence, optionally despawning it
/// once the fade completes.
///
/// The fade is handed to the audio thread as soon as `SampleEffects`
/// resolves a `VolumeNode`; the game side tracks elapsed time from that
/// moment purely to schedule completion — the ramp itself always runs on the
/// audio thread regardless of frame rate. On completion the entity is
/// despawned, or with [`keep_entity`](Self::keep_entity) only this component
/// is removed, and the surviving entity is left at
/// [`BaseVolume::SILENT`] so a later config change re-derives the silence
/// instead of reviving the sound at full category volume. An entity whose
/// effects never resolve (e.g. its voice was stolen mid-fade) still completes
/// once its duration plus a grace period has passed since insertion, so
/// nothing leaks.
#[derive(Component, Reflect, Debug, Clone)]
#[reflect(Component)]
#[require(BaseVolume)]
pub struct FadeOutAudio {
    /// Duration of the fade.
    pub duration: Duration,
    /// Whether to despawn the entity once the fade completes.
    pub despawn_on_complete: bool,
    /// Whether the fade has been handed to the audio thread yet.
    triggered: bool,
    /// Time elapsed since the fade was handed to the audio thread.
    elapsed: Duration,
    /// Time spent waiting for `SampleEffects` to resolve.
    waiting: Duration,
}

impl FadeOutAudio {
    /// Creates a fade-out to silence over `duration`, despawning the entity
    /// on completion.
    #[must_use]
    pub fn new(duration: Duration) -> Self {
        Self {
            duration,
            despawn_on_complete: true,
            triggered: false,
            elapsed: Duration::ZERO,
            waiting: Duration::ZERO,
        }
    }

    /// Keeps the entity alive after the fade completes instead of despawning
    /// it — the component removes itself on completion and the entity is
    /// left at [`BaseVolume::SILENT`]. Useful for silencing a looping sound
    /// without losing its identity.
    #[must_use]
    pub fn keep_entity(mut self) -> Self {
        self.despawn_on_complete = false;
        self
    }

    /// Whether the fade has run its course — its duration elapsed since being
    /// handed to the audio thread, or the unresolved-effects grace exhausted —
    /// so the next fade-system run completes it.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        if self.triggered {
            self.elapsed >= self.duration
        } else {
            self.waiting >= self.duration + UNRESOLVED_EFFECTS_GRACE
        }
    }

    /// Despawns the faded entity, or lands a kept one on
    /// [`BaseVolume::SILENT`] and removes this component.
    fn complete(&self, commands: &mut Commands, entity: Entity, base_volume: &mut BaseVolume) {
        if self.despawn_on_complete {
            commands.entity(entity).despawn();
        } else {
            // The fade landed the sound on silence deliberately, so silence is
            // its new baseline: without this the next config change would
            // recompute the node as `category × 1.0` and bring it back.
            *base_volume = BaseVolume::SILENT;
            commands.entity(entity).remove::<FadeOutAudio>();
        }
    }
}

/// System set containing the fade drive systems. The virtual queue's systems
/// run after this set, so a fade's completion (despawn or self-removal) is
/// applied before queue decisions read the entity's state.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FadeSystems;

/// Marker resource: guards [`plugin`] against double-registration.
///
/// [`crate::virtual_queue::VirtualVoiceQueuePlugin`] calls this function
/// directly (not through `app.add_plugins`, which would panic on a second
/// call for a second category type) — this resource makes repeated calls a
/// safe no-op instead, whether they come from multiple category types or a
/// user who also added `fade::plugin` explicitly.
#[derive(Resource)]
struct FadeSystemsRegistered;

/// Registers [`FadeInAudio`]/[`FadeOutAudio`] and their driving systems.
///
/// Safe to call more than once — only the first call has any effect. Add it
/// directly if you want fades without [`crate::virtual_queue`]; otherwise
/// [`VirtualVoiceQueuePlugin`](crate::virtual_queue::VirtualVoiceQueuePlugin)
/// pulls it in automatically.
pub fn plugin(app: &mut App) {
    if app.world().contains_resource::<FadeSystemsRegistered>() {
        return;
    }
    app.insert_resource(FadeSystemsRegistered);
    app.register_type::<FadeInAudio>();
    app.register_type::<FadeOutAudio>();
    // Fade-out first, deterministically: if one frame both demotes and
    // re-promotes fades on related entities, the fade-in lands last.
    app.add_systems(
        Update,
        (fade_out_audio_system, fade_in_audio_system)
            .chain()
            .in_set(FadeSystems),
    );
}

/// Hands [`FadeInAudio`] to the audio thread and removes the component.
fn fade_in_audio_system(
    mut commands: Commands,
    query: Query<(Entity, &FadeInAudio, &SampleEffects)>,
    mut volume_nodes: Query<(&VolumeNode, &mut AudioEvents)>,
) {
    for (entity, fade, effects) in &query {
        let Ok((volume_node, mut events)) = volume_nodes.get_effect_mut(effects) else {
            continue;
        };
        volume_node.fade_to(
            Volume::Linear(fade.target_volume),
            DurationSeconds(fade.duration.as_secs_f64()),
            &mut events,
        );
        commands.entity(entity).remove::<FadeInAudio>();
    }
}

/// Hands [`FadeOutAudio`] to the audio thread on first sight, then completes
/// (despawn or self-removal) once its duration has elapsed since triggering.
fn fade_out_audio_system(
    mut commands: Commands,
    time: Res<Time>,
    mut query: Query<(
        Entity,
        &mut FadeOutAudio,
        &mut BaseVolume,
        Option<&SampleEffects>,
    )>,
    mut volume_nodes: Query<(&VolumeNode, &mut AudioEvents)>,
) {
    let delta = time.delta();

    for (entity, mut fade, mut base_volume, effects) in &mut query {
        if fade.triggered {
            fade.elapsed += delta;
            if fade.is_complete() {
                fade.complete(&mut commands, entity, &mut base_volume);
            }
            continue;
        }

        if let Some(effects) = effects
            && let Ok((volume_node, mut events)) = volume_nodes.get_effect_mut(effects)
        {
            volume_node.fade_to(
                Volume::SILENT,
                DurationSeconds(fade.duration.as_secs_f64()),
                &mut events,
            );
            fade.triggered = true;
            continue;
        }

        fade.waiting += delta;
        if fade.is_complete() {
            fade.complete(&mut commands, entity, &mut base_volume);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::schedule::ScheduleBuildSettings;
    use msg_testing::{AppTesting, physics_app};

    fn fade_app() -> App {
        let mut app = physics_app();
        app.add_systems(Update, fade_out_audio_system);
        app
    }

    /// Steps enough fixed frames (~15.6ms each) to pass `duration` plus the
    /// unresolved-effects grace.
    fn steps_past_grace(app: &App, duration: Duration) -> usize {
        let timestep = app
            .world()
            .resource::<Time<Fixed>>()
            .timestep()
            .as_secs_f64();
        ((duration + UNRESOLVED_EFFECTS_GRACE).as_secs_f64() / timestep).ceil() as usize + 1
    }

    #[test]
    fn fade_in_keeps_an_amplifying_target_and_sanitizes_hostile_ones() {
        let fade = FadeInAudio::new(Duration::from_millis(100), 1.5);
        assert!((fade.target_volume - 1.5).abs() < f32::EPSILON);

        for hostile in [-0.5, f32::NAN, f32::INFINITY] {
            let fade = FadeInAudio::new(Duration::from_millis(100), hostile);
            assert_eq!(fade.target_volume, 0.0, "{hostile}");
        }
    }

    #[test]
    fn fade_out_despawns_by_default() {
        let fade = FadeOutAudio::new(Duration::from_millis(50));
        assert!(fade.despawn_on_complete);
    }

    #[test]
    fn fade_out_keep_entity_disables_despawn() {
        let fade = FadeOutAudio::new(Duration::from_millis(50)).keep_entity();
        assert!(!fade.despawn_on_complete);
    }

    #[test]
    fn untriggered_fade_out_survives_its_duration_then_hits_the_grace_deadline() {
        let mut app = fade_app();
        let duration = Duration::from_millis(10);

        // `AudioEvents` never resolves without a running audio context, so
        // the fade stays untriggered and only the fallback deadline applies.
        let entity = app
            .world_mut()
            .spawn((
                FadeOutAudio::new(duration),
                sample_effects![VolumeNode::from_linear(1.0)],
            ))
            .id();

        // Well past the 10ms duration but within the grace: still alive, so
        // a late-resolving fade would keep its full tail.
        app.update_n(3);
        assert!(app.world().get_entity(entity).is_ok());

        let steps = steps_past_grace(&app, duration);
        app.update_n(steps);
        assert!(app.world().get_entity(entity).is_err());
    }

    #[test]
    fn a_completed_keep_entity_fade_lands_on_silence() {
        let mut app = fade_app();
        let duration = Duration::from_millis(10);

        let entity = app
            .world_mut()
            .spawn((
                FadeOutAudio::new(duration).keep_entity(),
                BaseVolume(0.8),
                sample_effects![VolumeNode::from_linear(0.8)],
            ))
            .id();

        let steps = steps_past_grace(&app, duration);
        app.update_n(steps);
        assert_eq!(
            app.world().get::<BaseVolume>(entity).copied(),
            Some(BaseVolume::SILENT),
            "the fade's landing volume is the sound's new baseline, so a later \
             config change re-derives silence instead of reviving it"
        );
    }

    #[derive(Component)]
    struct Emitter;

    /// Despawns every emitter in the frame a fade completes.
    fn despawn_emitters_as_fades_complete(
        mut commands: Commands,
        time: Res<Time>,
        fades: Query<&FadeOutAudio>,
        emitters: Query<Entity, With<Emitter>>,
    ) {
        let completing = fades.iter().any(|fade| {
            let mut next = fade.clone();
            next.waiting += time.delta();
            next.is_complete()
        });
        if completing {
            for emitter in &emitters {
                commands.entity(emitter).despawn();
            }
        }
    }

    #[test]
    fn a_keep_entity_fade_completing_as_its_emitter_despawns_does_not_panic() {
        let mut app = physics_app();
        // One command flush for both systems, the emitter's despawn first —
        // the order a sound's owner dying in the fade's own frame produces.
        app.edit_schedule(Update, |schedule| {
            schedule.set_build_settings(ScheduleBuildSettings {
                auto_insert_apply_deferred: false,
                ..default()
            });
        });
        app.add_systems(
            Update,
            (despawn_emitters_as_fades_complete, fade_out_audio_system).chain(),
        );
        let duration = Duration::from_millis(10);
        let steps = steps_past_grace(&app, duration);

        let emitter = app.world_mut().spawn(Emitter).id();
        let sound = app
            .world_mut()
            .spawn((
                FadeOutAudio::new(duration).keep_entity(),
                sample_effects![VolumeNode::from_linear(1.0)],
                ChildOf(emitter),
            ))
            .id();

        app.update_n(steps);
        assert!(app.world().get_entity(sound).is_err());
    }

    #[test]
    fn keep_entity_fade_out_removes_itself_and_leaves_the_entity() {
        let mut app = fade_app();
        let duration = Duration::from_millis(10);

        let entity = app
            .world_mut()
            .spawn((
                FadeOutAudio::new(duration).keep_entity(),
                sample_effects![VolumeNode::from_linear(1.0)],
            ))
            .id();

        let steps = steps_past_grace(&app, duration);
        app.update_n(steps + 3);
        assert!(app.world().get_entity(entity).is_ok());
        assert!(app.world().get::<FadeOutAudio>(entity).is_none());
    }
}
