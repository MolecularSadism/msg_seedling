//! # msg_seedling
//!
//! A seedling-powered audio management crate for Bevy games.
//!
//! Built on [`bevy_seedling`](https://crates.io/crates/bevy_seedling) (firewheel),
//! providing category-based volume control, spatial audio, and playback
//! randomization through a simple message-based API.
//!
//! ## What is here
//!
//! [`MsgSeedlingPlugin`] is the core: messages to play, stop and fade audio by
//! category, and config-driven volume. Everything else is opt-in and composes
//! with it.
//!
//! | Module | Plugin | What it adds |
//! |--------|--------|--------------|
//! | [`damping`] | [`DampingPlugin<C>`](damping::DampingPlugin) | world-space fields that muffle the sound crossing them, on volume, cutoff and pitch |
//! | [`ducking`] | shared with [`damping`], or [`ducking::plugin`] | one mix-wide sidechain envelope so a crucial cue lands |
//! | [`virtual_queue`] | [`VirtualVoiceQueuePlugin<C>`](virtual_queue::VirtualVoiceQueuePlugin) | voices ranked by how loud each sound reaches the listener, per pool and per sample, crossfading instead of hard-cutting |
//! | [`attenuation`] | — | the spatial distance model evaluated game-side, for ranking |
//! | [`mix_fade`] | [`MixFadePlugin<Conf>`](mix_fade::MixFadePlugin) | fading the whole main bus at once |
//! | [`fade`] | [`fade::plugin`] | `FadeInAudio`/`FadeOutAudio` for any sample entity |
//! | [`device_follow`] | [`device_follow::plugin`] | keeps the stream on the OS default output device (native only) |
//! | [`null_backend`] | [`NullBackendPlugin`] | runs the whole graph with no device and meters what it renders (native only) |
//! | [`null_backend`] | [`NullFallbackPlugin`] | runs the graph on the null backend when the device stream fails to start (native only) |
//!
//! ## The volume model
//!
//! A sound's gain is a *product of independently-owned layers* — `category
//! volume × `[`BaseVolume`]` × damping × duck` — and every system that writes a
//! sound's volume node recomputes that whole product rather than overwriting
//! it. [`baseline`] is where the per-sound halves of it live, and why the
//! layers compose instead of racing.
//!
//! Every factor is a *level* on firewheel's `Volume::Linear` fader scale, not
//! an amplitude: firewheel applies a level `v` as the amplitude `v²`, so `0.5`
//! sits 12 dB below unity. Levels multiply into a level, and the product maps
//! to amplitude once, on the audio thread. Anything that needs the amplitude
//! itself — ranking voices by loudness, a dB figure — goes through
//! `Volume::amp`.
//!
//! ## Quick Start
//!
//! 1. Define your audio categories:
//!
//! ```
//! use bevy::prelude::*;
//! use msg_seedling::prelude::*;
//!
//! #[derive(Component, Clone, Copy, Default, Debug, PartialEq, Eq, Hash, Reflect)]
//! #[reflect(Component)]
//! pub enum Sound {
//!     #[default]
//!     Music,
//!     Sfx,
//!     Ambience,
//! }
//!
//! #[derive(Resource, Clone, Default)]
//! pub struct GameAudioConfig {
//!     pub master: f32,
//!     pub music: f32,
//!     pub sfx: f32,
//!     pub ambience: f32,
//! }
//!
//! impl AudioConfig for GameAudioConfig {
//!     fn master_volume(&self) -> f32 { self.master }
//! }
//!
//! impl AudioCategory for Sound {
//!     type Config = GameAudioConfig;
//!     fn volume(&self, config: &GameAudioConfig) -> f32 {
//!         match self {
//!             Sound::Music => config.music,
//!             Sound::Sfx => config.sfx,
//!             Sound::Ambience => config.ambience,
//!         }
//!     }
//! }
//! ```
//!
//! 2. Add the plugin:
//!
//! ```
//! # use bevy::prelude::*;
//! # use msg_seedling::prelude::*;
//! # #[derive(Component, Clone, Copy, Default, Debug, PartialEq, Eq, Hash, Reflect)]
//! # #[reflect(Component)]
//! # enum Sound { #[default] Sfx }
//! # #[derive(Resource, Clone, Default)]
//! # struct GameAudioConfig;
//! # impl AudioConfig for GameAudioConfig {
//! #     fn master_volume(&self) -> f32 { 1.0 }
//! # }
//! # impl AudioCategory for Sound {
//! #     type Config = GameAudioConfig;
//! #     fn volume(&self, _config: &GameAudioConfig) -> f32 { 1.0 }
//! # }
//! # let mut app = App::new();
//! # app.add_plugins(MinimalPlugins);
//! # app.init_resource::<GameAudioConfig>();
//! app.add_plugins(MsgSeedlingPlugin::<Sound>::default());
//! ```
//!
//!    On native targets, [`device_follow::plugin`] is a separate, optional
//!    plugin that keeps the stream on the OS default output device as the
//!    user switches it. It is independent of the category type, so add it
//!    once:
//!
//! ```
//! # use bevy::prelude::*;
//! # let mut app = App::new();
//! # app.add_plugins(MinimalPlugins);
//! app.add_plugins(msg_seedling::device_follow::plugin);
//! # app.update();
//! ```
//!
//! 3. Play audio:
//!
//! ```
//! # use bevy::prelude::*;
//! # use msg_seedling::prelude::*;
//! # #[derive(Component, Clone, Copy, Default, Debug, PartialEq, Eq, Hash, Reflect)]
//! # #[reflect(Component)]
//! # enum Sound { #[default] Sfx, Music }
//! # #[derive(Resource, Clone, Default)]
//! # struct GameAudioConfig;
//! # impl AudioConfig for GameAudioConfig {
//! #     fn master_volume(&self) -> f32 { 1.0 }
//! # }
//! # impl AudioCategory for Sound {
//! #     type Config = GameAudioConfig;
//! #     fn volume(&self, _config: &GameAudioConfig) -> f32 { 1.0 }
//! # }
//! fn play_sounds(mut writer: MessageWriter<PlayAudio<Sound>>) {
//!     # let sfx_handle: Handle<AudioSample> = Handle::default();
//!     # let music_handle = sfx_handle.clone();
//!     # let step_handle = sfx_handle.clone();
//!     # let explosion_handle = sfx_handle.clone();
//!     # let player_entity = Entity::from_bits(1);
//!     // One-shot with default randomization
//!     writer.write(PlayAudio::new(sfx_handle, Sound::Sfx));
//!
//!     // Looping music
//!     writer.write(PlayAudio::new(music_handle, Sound::Music).looping());
//!
//!     // Spatial, attached to an entity
//!     writer.write(PlayAudio::new(step_handle, Sound::Sfx).with_parent(player_entity));
//!
//!     // Spatial at a world position
//!     writer.write(PlayAudio::new(explosion_handle, Sound::Sfx).at(Vec2::new(100.0, 50.0)));
//! }
//! # let mut app = App::new();
//! # app.add_plugins(MinimalPlugins);
//! # app.add_message::<PlayAudio<Sound>>();
//! # app.add_systems(Update, play_sounds);
//! # app.update();
//! ```
//!
//! ## Bevy's own audio stack
//!
//! Bevy's `bevy_audio` feature comes along with its `2d`, `3d` and `ui` feature
//! groups, so `DefaultPlugins` usually carries `AudioPlugin` whether or not an
//! app wants it. Nothing here routes through it — every sound is a
//! `bevy_seedling` sample — so it is dead weight at best: the two stacks each
//! open an OS output stream and register competing loaders for `ogg`/`wav`/`mp3`,
//! and on Linux they pull in two `alsa-sys` majors that cannot link together.
//! Turn bevy's `bevy_audio` feature off; while it is on, build `DefaultPlugins`
//! with `.disable::<bevy::audio::AudioPlugin>()`.
//!
//! This crate stays buildable either way — its imports name `bevy_seedling`'s
//! types explicitly wherever `bevy::prelude` would export the same name — and
//! [`BevyAudioGuardPlugin`] warns at startup when `AudioPlugin` is live anyway.

pub mod attenuation;
pub mod baseline;
pub mod bevy_audio_guard;
pub mod damping;
#[cfg(not(target_arch = "wasm32"))]
pub mod device_follow;
pub mod ducking;
pub mod fade;
mod handlers;
mod messages;
pub mod mix_fade;
#[cfg(not(target_arch = "wasm32"))]
pub mod null_backend;
mod randomization;
pub mod remaining_loudness;
#[cfg(test)]
mod tests;
mod traits;
pub mod virtual_queue;
mod volume;

pub use baseline::{BasePitch, BaseVolume};
pub use bevy_audio_guard::BevyAudioGuardPlugin;
pub use damping::{
    ActiveField, DampingPlugin, DampingTargets, OPEN_CUTOFF_HZ, SelfDrivenVolume, SoundDamping,
    SoundDampingField, UndampedSound, apply_sound_damping, nearest_listener,
};
#[cfg(not(target_arch = "wasm32"))]
pub use device_follow::FollowDefaultAudioDevice;
pub use ducking::{DuckingEnvelope, Ducks, tick_ducking_envelope};
pub use fade::{FadeInAudio, FadeOutAudio, FadeSystems};
pub use messages::{FadeAudio, PlayAudio, SpatialPosition, StopAudio};
pub use mix_fade::{FadeMix, MixFadePlugin, MixFadeState, MixLevel, fade_target};
#[cfg(not(target_arch = "wasm32"))]
pub use null_backend::{NullBackendConfig, NullBackendPlugin, NullFallbackPlugin, NullOutputMeter};
pub use randomization::{DefaultRandomization, Randomization};
pub use remaining_loudness::{RemainingLoudness, RemainingLoudnessCurves};
pub use traits::{AudioCategory, AudioConfig};
pub use virtual_queue::{
    AdmissionGate, AdmissionRejection, AdmissionRequest, AdmissionState, Audible,
    DEFAULT_DISPLACEMENT_MARGIN, DisplacementCandidate, PlayQueuedAudio, QueueLane,
    QueuePoolRouter, Retiring, StopQueuedAudio, VirtualQueueSystems, VirtualSound,
    VirtualVoiceBudget, VirtualVoiceQueuePlugin, VoiceCandidate, VoiceDecision, VoiceRanking,
    displacement_target, rank_voices,
};

use bevy::prelude::*;
use bevy_seedling::prelude::*;

/// System set containing the config-driven volume-update systems, so other
/// volume writers (e.g. [`damping::apply_sound_damping`]) can order after
/// them and keep the last word within one frame.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct VolumeSystems;

/// Main plugin for `msg_seedling`.
///
/// Registers messages and adds all handler and volume systems.
///
/// **Important:** You must also add `SeedlingPlugins` (or your chosen platform plugin)
/// before adding this plugin.
///
/// Also adds [`BevyAudioGuardPlugin`], which warns when Bevy's own `AudioPlugin`
/// is running alongside `bevy_seedling`.
///
/// # Type Parameters
///
/// - `C`: Your audio category type implementing [`AudioCategory`].
///
/// # Configuration
///
/// ```
/// # use bevy::prelude::*;
/// # use msg_seedling::prelude::*;
/// # #[derive(Component, Clone, Copy, Default, Debug, PartialEq, Eq, Hash, Reflect)]
/// # #[reflect(Component)]
/// # enum Sound { #[default] Sfx }
/// # #[derive(Resource, Clone, Default)]
/// # struct GameAudioConfig;
/// # impl AudioConfig for GameAudioConfig {
/// #     fn master_volume(&self) -> f32 { 1.0 }
/// # }
/// # impl AudioCategory for Sound {
/// #     type Config = GameAudioConfig;
/// #     fn volume(&self, _config: &GameAudioConfig) -> f32 { 1.0 }
/// # }
/// # let mut app = App::new();
/// # app.add_plugins(MinimalPlugins);
/// # app.init_resource::<GameAudioConfig>();
/// // Default: ±20% randomization for both volume and speed
/// app.add_plugins(MsgSeedlingPlugin::<Sound>::default());
///
/// # let mut app = App::new();
/// # app.add_plugins(MinimalPlugins);
/// # app.init_resource::<GameAudioConfig>();
/// // Custom randomization defaults and spatial scale
/// app.add_plugins(
///     MsgSeedlingPlugin::<Sound>::new()
///         .with_default_randomization(DefaultRandomization {
///             volume: Some(0.1),
///             speed: None,
///         })
///         .with_spatial_scale(Vec3::splat(1.0 / 100.0))
/// );
/// ```
pub struct MsgSeedlingPlugin<C: AudioCategory> {
    default_randomization: DefaultRandomization,
    spatial_scale: Option<Vec3>,
    _phantom: std::marker::PhantomData<C>,
}

impl<C: AudioCategory> Default for MsgSeedlingPlugin<C> {
    fn default() -> Self {
        Self {
            default_randomization: DefaultRandomization::default(),
            spatial_scale: None,
            _phantom: std::marker::PhantomData,
        }
    }
}

impl<C: AudioCategory> MsgSeedlingPlugin<C> {
    /// Creates a new plugin with default settings.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the default randomization for all audio.
    #[must_use]
    pub fn with_default_randomization(mut self, defaults: DefaultRandomization) -> Self {
        self.default_randomization = defaults;
        self
    }

    /// Sets the spatial audio scale.
    ///
    /// For 2D games, use `Vec3::splat(1.0 / pixels_per_unit)`.
    /// For example, `Vec3::splat(1.0 / 100.0)` means 100 pixels = 1 audio unit.
    #[must_use]
    pub fn with_spatial_scale(mut self, scale: Vec3) -> Self {
        self.spatial_scale = Some(scale);
        self
    }
}

impl<C: AudioCategory> Plugin for MsgSeedlingPlugin<C> {
    fn build(&self, app: &mut App) {
        // One guard per app, however many category plugins are added.
        if !app.is_plugin_added::<BevyAudioGuardPlugin>() {
            app.add_plugins(BevyAudioGuardPlugin);
        }

        // FadeAudio drives its fades through the shared fade components;
        // registration is idempotent across category types.
        crate::fade::plugin(app);

        // Every sound this plugin spawns carries both baselines.
        crate::baseline::register_types(app);

        // Insert resources
        app.insert_resource(self.default_randomization.clone());

        if let Some(scale) = self.spatial_scale {
            app.insert_resource(DefaultSpatialScale(scale));
        }

        // Register messages
        app.add_message::<PlayAudio<C>>();
        app.add_message::<StopAudio<C>>();
        app.add_message::<FadeAudio<C>>();
        app.register_type::<PlayAudio<C>>();
        app.register_type::<StopAudio<C>>();
        app.register_type::<FadeAudio<C>>();

        // Add systems
        app.add_systems(
            Update,
            (
                handlers::handle_play_audio::<C>,
                handlers::handle_stop_audio::<C>,
                handlers::handle_fade_audio::<C>,
                (
                    volume::update_master_volume::<C>.run_if(resource_changed::<C::Config>),
                    volume::update_category_volumes::<C>.run_if(resource_changed::<C::Config>),
                )
                    .in_set(VolumeSystems),
            ),
        );
    }
}

/// Re-export of handler systems for custom scheduling.
pub mod audio_systems {
    pub use crate::handlers::{handle_fade_audio, handle_play_audio, handle_stop_audio};
    pub use crate::volume::{update_category_volumes, update_master_volume};
}

/// Prelude module for convenient imports.
pub mod prelude {
    pub use crate::MsgSeedlingPlugin;
    pub use crate::baseline::{BasePitch, BaseVolume};
    pub use crate::bevy_audio_guard::BevyAudioGuardPlugin;
    pub use crate::damping::{
        DampingPlugin, DampingTargets, SelfDrivenVolume, SoundDamping, SoundDampingField,
        UndampedSound,
    };
    #[cfg(not(target_arch = "wasm32"))]
    pub use crate::device_follow::FollowDefaultAudioDevice;
    pub use crate::ducking::{DuckingEnvelope, Ducks};
    pub use crate::fade::{FadeInAudio, FadeOutAudio};
    pub use crate::messages::{FadeAudio, PlayAudio, SpatialPosition, StopAudio};
    pub use crate::mix_fade::{FadeMix, MixFadePlugin, MixFadeState, MixLevel};
    pub use crate::randomization::{DefaultRandomization, Randomization};
    pub use crate::traits::{AudioCategory, AudioConfig};
    pub use crate::virtual_queue::{
        Audible, PlayQueuedAudio, QueueLane, QueuePoolRouter, Retiring, StopQueuedAudio,
        VirtualQueueSystems, VirtualSound, VirtualVoiceBudget, VirtualVoiceQueuePlugin,
    };

    // Re-export commonly needed seedling types
    pub use bevy_seedling::prelude::{
        DefaultSpatialScale, MainBus, SpatialListener2D, SpatialListener3D, VolumeNode,
    };
    pub use bevy_seedling::sample::AudioSample;
}
