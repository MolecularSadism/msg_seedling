//! Micro-benchmarks for the per-frame damping, ducking and voice-ranking math.
//!
//! Every input is fixed — no RNG, no wall-clock dependence — so numbers are
//! comparable across runs and commits. These cover the pure functions the
//! per-frame systems call: field influence, multi-field resolution (including
//! the geometric cutoff/speed interpolation), the ducking envelope tick, the
//! game-side distance model, and the virtual queue's whole-set ranking. `queue_frame` runs the
//! queue's systems themselves.

use std::hint::black_box;

use bevy::asset::uuid::Uuid;
use bevy::prelude::*;
use bevy_seedling::prelude::{DefaultPool, SpatialBasicNode};
use bevy_seedling::sample::AudioSample;
use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use msg_seedling::attenuation::spatial_gain;
use msg_seedling::virtual_queue::{
    QueueLane, QueuePoolRouter, VirtualSound, VirtualVoiceQueuePlugin,
};
use msg_seedling::{
    ActiveField, AudioCategory, AudioConfig, DuckingEnvelope, RemainingLoudness, SoundDamping,
    SoundDampingField, VoiceCandidate, rank_voices,
};

/// A deterministic spread of fields: centres marching along the x axis, each
/// with a distinct authored volume, cutoff, and speed so every axis of the
/// per-field accumulation does real work.
fn make_fields(count: usize) -> Vec<(Vec2, SoundDampingField)> {
    (0..count)
        .map(|i| {
            let i = i as f32;
            (
                Vec2::new(i * 4.0, 0.0),
                SoundDampingField {
                    radius: 10.0,
                    volume: 0.2 + i * 0.05,
                    cutoff_hz: 300.0 + i * 150.0,
                    speed: 0.5 + i * 0.03,
                    ..Default::default()
                },
            )
        })
        .collect()
}

/// Pairs the fields with a fixed listener, exactly as `apply_sound_damping`
/// does once per frame.
fn activate(fields: &[(Vec2, SoundDampingField)], listener: Vec2) -> Vec<ActiveField<'_>> {
    fields
        .iter()
        .map(|(centre, field)| ActiveField::new(*centre, field, Some(listener)))
        .collect()
}

fn bench_influence(c: &mut Criterion) {
    let field = SoundDampingField {
        radius: 10.0,
        volume: 0.25,
        cutoff_hz: 400.0,
        speed: 0.8,
        ..Default::default()
    };
    let mut group = c.benchmark_group("influence");
    for (label, distance) in [("centre", 0.0), ("halfway", 5.0), ("outside", 25.0)] {
        group.bench_with_input(BenchmarkId::from_parameter(label), &distance, |b, &d| {
            b.iter(|| black_box(&field).influence(black_box(d)));
        });
    }
    group.finish();
}

fn bench_resolve(c: &mut Criterion) {
    let listener = Vec2::new(2.0, 3.0);
    let source = Vec2::new(3.0, 1.0);
    let mut group = c.benchmark_group("resolve");
    for count in [1usize, 4, 16] {
        let fields = make_fields(count);
        let active = activate(&fields, listener);
        group.bench_with_input(BenchmarkId::from_parameter(count), &active, |b, active| {
            b.iter(|| SoundDamping::resolve(black_box(active), black_box(source)));
        });
    }
    group.finish();
}

fn bench_resolve_positionless(c: &mut Criterion) {
    let listener = Vec2::new(2.0, 3.0);
    let fields = make_fields(4);
    let active = activate(&fields, listener);
    c.bench_function("resolve_positionless/4", |b| {
        b.iter(|| SoundDamping::resolve_positionless(black_box(&active)));
    });
}

/// One field at half depth: both geometric axes — the log-space cutoff slide
/// and the octave-true speed bend — run their `powf` at a fractional
/// influence, the hot case for a source drifting through a field.
fn bench_geometric_axes(c: &mut Criterion) {
    let field = SoundDampingField {
        radius: 10.0,
        volume: 1.0,
        cutoff_hz: 400.0,
        speed: 0.25,
        ..Default::default()
    };
    let centre = Vec2::ZERO;
    let source = Vec2::new(5.0, 0.0);
    let active = [ActiveField::new(centre, &field, None)];
    c.bench_function("geometric_axes/half_influence", |b| {
        b.iter(|| SoundDamping::resolve(black_box(&active), black_box(source)));
    });
}

fn bench_duck_tick(c: &mut Criterion) {
    let mut attacking = DuckingEnvelope::default();
    attacking.trigger();

    // Walk a copy to mid-release: attack bottomed out, hold lapsed, gain on
    // its way back up — the envelope is `Copy`, so each iteration restarts
    // from the same frozen state.
    let mut releasing = attacking;
    releasing.tick(releasing.attack_secs);
    releasing.tick(releasing.hold_secs + 0.01);
    releasing.tick(0.05);

    let mut group = c.benchmark_group("duck_tick");
    group.bench_function("attack", |b| {
        b.iter(|| {
            let mut duck = black_box(attacking);
            duck.tick(black_box(0.008));
            duck
        });
    });
    group.bench_function("release", |b| {
        b.iter(|| {
            let mut duck = black_box(releasing);
            duck.tick(black_box(0.008));
            duck
        });
    });
    group.finish();
}

/// The distance model at a point past the reference distance, where the
/// inverse curve does its division — evaluated per spatial entry per frame.
fn bench_spatial_gain(c: &mut Criterion) {
    let node = SpatialBasicNode::default();
    c.bench_function("spatial_gain/inverse", |b| {
        b.iter(|| spatial_gain(black_box(&node), black_box(37.5)));
    });
}

/// A deterministic swarm: three lanes, a dozen samples each capped at five
/// voices, a quarter of the entries already audible, significances spread so
/// the sort does real work.
fn make_candidates(count: usize) -> Vec<VoiceCandidate<u32>> {
    (0..count)
        .map(|i| {
            let id = u32::try_from(i).expect("bench sizes fit in u32");
            VoiceCandidate {
                entity: Entity::from_raw_u32(id).expect("valid index"),
                lane: i % 3,
                key: id % 12,
                tier: i32::from(i % 7 == 0),
                significance: ((i * 7919) % 1000) as f32 / 1000.0,
                audible: i % 4 == 0,
                eligible: i % 13 != 0,
                max_audible: Some(5),
                sequence: u64::from(id),
            }
        })
        .collect()
}

fn bench_rank_voices(c: &mut Criterion) {
    let capacity = [48, 24, 8];
    let mut group = c.benchmark_group("rank_voices");
    for count in [64usize, 256, 1024] {
        let candidates = make_candidates(count);
        group.bench_with_input(
            BenchmarkId::from_parameter(count),
            &candidates,
            |b, candidates| {
                b.iter(|| rank_voices(black_box(candidates), black_box(&capacity)));
            },
        );
    }
    group.finish();
}

#[derive(Component, Clone, Copy, Default, Debug, PartialEq, Eq, Hash, Reflect)]
#[reflect(Component)]
struct Effects;

#[derive(Resource, Clone, Default, Reflect)]
#[reflect(Resource)]
struct FullVolume;

impl AudioConfig for FullVolume {
    fn master_volume(&self) -> f32 {
        1.0
    }
}

impl AudioCategory for Effects {
    type Config = FullVolume;
    fn volume(&self, _: &Self::Config) -> f32 {
        1.0
    }
}

/// A frame of the whole queue over `count` admitted loops that already hold their voices or wait
/// for one: no sound starts or ends, as in most frames of play.
fn bench_queue_frame(c: &mut Criterion) {
    let mut group = c.benchmark_group("queue_frame");
    for count in [16u32, 64, 256] {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            VirtualVoiceQueuePlugin::<Effects>::new().with_pool_router(QueuePoolRouter::new(
                vec![QueueLane::new(DefaultPool, 32)],
                |_| 0,
            )),
        ));
        for i in 0..count {
            let sample: Handle<AudioSample> = Handle::Uuid(
                Uuid::from_u128(u128::from(i % 12) + 1),
                core::marker::PhantomData,
            );
            app.world_mut().spawn(
                VirtualSound::new(sample, Effects)
                    .looping()
                    .with_max_audible(5),
            );
        }
        for _ in 0..4 {
            app.update();
        }
        group.bench_function(BenchmarkId::from_parameter(count), |b| {
            b.iter(|| app.update());
        });
    }
    group.finish();
}

/// Measuring the curve of a three-second stereo sample at 48 kHz: what the
/// first ranked one-shot of a sample costs, once.
fn bench_measure_remaining_loudness(c: &mut Criterion) {
    const RATE: usize = 48_000;
    let channel: Vec<f32> = (0..3 * RATE)
        .map(|i| (i as f32 * 0.06).sin() / (1.0 + i as f32 / RATE as f32))
        .collect();
    let sample = AudioSample::new(
        vec![channel.clone(), channel],
        core::num::NonZeroU32::new(RATE as u32).expect("non-zero"),
    );
    c.bench_function("remaining_loudness/measure_3s_stereo", |b| {
        b.iter(|| RemainingLoudness::measure(black_box(&sample)));
    });
}

criterion_group!(
    benches,
    bench_influence,
    bench_resolve,
    bench_resolve_positionless,
    bench_geometric_axes,
    bench_duck_tick,
    bench_spatial_gain,
    bench_rank_voices,
    bench_queue_frame,
    bench_measure_remaining_loudness,
);
criterion_main!(benches);
