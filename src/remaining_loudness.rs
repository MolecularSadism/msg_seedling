//! How loud a sample still gets from any point of its playback on.
//!
//! [`RemainingLoudness`] holds one sample's measured curve, and
//! [`RemainingLoudnessCurves`] keeps one per sample, measured the first time it
//! is asked for. The [virtual queue](crate::virtual_queue) multiplies a playing
//! one-shot's significance by it, so a nearly silent tail ranks as quiet as it
//! sounds instead of as loud as its attack.

use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy_seedling::sample::AudioSample;

/// Length of one measured window, in seconds.
const WINDOW_SECS: f64 = 0.01;

/// The loudest moment a sample has left at each point of its playback,
/// relative to its loudest moment overall.
///
/// Loudness is the RMS amplitude over 10 ms windows. The curve never rises, and
/// it stays at `1.0` up to the sample's loudest window, so a sound that peaks
/// late keeps its full weight until it has peaked.
#[derive(Clone, Debug, PartialEq)]
pub struct RemainingLoudness(Vec<f32>);

impl RemainingLoudness {
    /// Measures `sample`.
    ///
    /// Returns `None` for a sample with no sound in it, which has no loudest
    /// moment to measure against.
    #[must_use]
    pub fn measure(sample: &AudioSample) -> Option<Self> {
        let resource = sample.get();
        let rate = resource
            .sample_rate()
            .unwrap_or_else(|| sample.original_sample_rate());
        let window = ((f64::from(rate.get()) * WINDOW_SECS) as usize).max(1);
        let length = resource.len_frames();
        let mut channels = vec![vec![0.0_f32; window]; resource.num_channels().get()];

        let mut curve = Vec::with_capacity(length.div_ceil(window as u64) as usize);
        let mut start = 0;
        while start < length {
            let frames = (length - start).min(window as u64) as usize;
            let mut buffers: Vec<&mut [f32]> = channels.iter_mut().map(Vec::as_mut_slice).collect();
            resource.fill_buffers(&mut buffers, 0..frames, start);
            let energy: f32 = channels
                .iter()
                .flat_map(|channel| &channel[..frames])
                .filter(|value| value.is_finite())
                .map(|value| value * value)
                .sum();
            // Over the whole window, so a short last one is not overrated.
            curve.push((energy / (window * channels.len()) as f32).sqrt());
            start += frames as u64;
        }

        let mut loudest = 0.0_f32;
        for value in curve.iter_mut().rev() {
            loudest = loudest.max(*value);
            *value = loudest;
        }
        if loudest <= 0.0 {
            return None;
        }
        for value in &mut curve {
            *value /= loudest;
        }
        Some(Self(curve))
    }

    /// The loudest moment left from `secs` into the sample, in `0.0..=1.0` of
    /// its loudest overall. Past the end it is `0.0`.
    #[must_use]
    pub fn at(&self, secs: f64) -> f32 {
        let window = (secs.max(0.0) / WINDOW_SECS) as usize;
        self.0.get(window).copied().unwrap_or(0.0)
    }
}

/// The [`RemainingLoudness`] of every sample asked for so far.
///
/// A sample is measured on first use, not when it loads: looping music is never
/// asked for and can be minutes long. An edited or unloaded sample is forgotten
/// and measured again when next needed.
#[derive(Resource, Debug, Default)]
pub struct RemainingLoudnessCurves(HashMap<AssetId<AudioSample>, Option<RemainingLoudness>>);

impl RemainingLoudnessCurves {
    /// The fraction of its peak loudness the sample `id` still reaches from
    /// `secs` on. `1.0` while the sample is not loaded, or when it is silent
    /// throughout.
    pub fn remaining(
        &mut self,
        id: AssetId<AudioSample>,
        secs: f64,
        samples: &Assets<AudioSample>,
    ) -> f32 {
        if !self.0.contains_key(&id) {
            let Some(sample) = samples.get(id) else {
                return 1.0;
            };
            self.0.insert(id, RemainingLoudness::measure(sample));
        }
        self.0[&id].as_ref().map_or(1.0, |curve| curve.at(secs))
    }

    /// How many samples have been measured.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether no sample has been measured yet.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Adds the curves and the upkeep that forgets stale ones. Idempotent.
pub(crate) fn plugin(app: &mut App) {
    if app.world().contains_resource::<RemainingLoudnessCurves>() {
        return;
    }
    app.init_resource::<RemainingLoudnessCurves>();
    app.add_systems(
        PostUpdate,
        forget_changed_samples.run_if(resource_exists::<Messages<AssetEvent<AudioSample>>>),
    );
}

/// Forgets the curve of every sample that changed or unloaded.
fn forget_changed_samples(
    mut curves: ResMut<RemainingLoudnessCurves>,
    mut events: MessageReader<AssetEvent<AudioSample>>,
) {
    for event in events.read() {
        if let AssetEvent::Modified { id } | AssetEvent::Removed { id } = event {
            curves.0.remove(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU32;

    use super::*;

    const RATE: u32 = 1000;

    /// A mono sample holding each `(seconds, level)` stretch in turn.
    fn sample(stretches: &[(f64, f32)]) -> AudioSample {
        let data: Vec<f32> = stretches
            .iter()
            .flat_map(|&(secs, level)| {
                core::iter::repeat_n(level, (secs * f64::from(RATE)) as usize)
            })
            .collect();
        AudioSample::new(vec![data], NonZeroU32::new(RATE).unwrap())
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn a_tail_keeps_only_what_it_still_reaches() {
        let curve = RemainingLoudness::measure(&sample(&[(0.1, 0.8), (0.1, 0.2)])).unwrap();
        assert!(close(curve.at(0.0), 1.0));
        assert!(close(curve.at(0.05), 1.0));
        assert!(close(curve.at(0.15), 0.25));
        assert!(close(curve.at(0.25), 0.0), "nothing is left past the end");
    }

    #[test]
    fn a_late_peak_keeps_its_full_weight_until_it_has_passed() {
        let curve =
            RemainingLoudness::measure(&sample(&[(0.1, 0.1), (0.1, 0.9), (0.1, 0.3)])).unwrap();
        assert!(close(curve.at(0.0), 1.0));
        assert!(close(curve.at(0.15), 1.0));
        assert!(close(curve.at(0.25), 1.0 / 3.0));
    }

    #[test]
    fn a_silent_or_empty_sample_has_no_curve() {
        assert_eq!(RemainingLoudness::measure(&sample(&[(0.1, 0.0)])), None);
        assert_eq!(RemainingLoudness::measure(&sample(&[])), None);
    }

    #[test]
    fn a_sample_is_measured_once_and_again_after_it_changed() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()));
        app.init_asset::<AudioSample>();
        app.init_resource::<RemainingLoudnessCurves>();
        app.add_systems(Update, forget_changed_samples);

        let handle = app
            .world_mut()
            .resource_mut::<Assets<AudioSample>>()
            .add(sample(&[(0.1, 1.0), (0.1, 0.5)]));
        let remaining = |app: &mut App| {
            app.world_mut()
                .resource_scope(|world, mut curves: Mut<RemainingLoudnessCurves>| {
                    curves.remaining(handle.id(), 0.15, world.resource::<Assets<AudioSample>>())
                })
        };
        assert!(close(remaining(&mut app), 0.5));

        let edited = sample(&[(0.1, 1.0), (0.1, 0.1)]);
        *app.world_mut()
            .resource_mut::<Assets<AudioSample>>()
            .get_mut(&handle)
            .unwrap() = edited;
        assert!(close(remaining(&mut app), 0.5), "the curve is kept");
        app.update();
        app.update();
        assert!(close(remaining(&mut app), 0.1), "the edit is measured");
    }

    #[test]
    fn a_sample_that_is_not_loaded_counts_in_full() {
        let mut curves = RemainingLoudnessCurves::default();
        let samples = Assets::<AudioSample>::default();
        let id = Handle::<AudioSample>::default().id();
        assert!(close(curves.remaining(id, 1.0, &samples), 1.0));
        assert!(curves.is_empty(), "measured once it arrives");
    }
}
