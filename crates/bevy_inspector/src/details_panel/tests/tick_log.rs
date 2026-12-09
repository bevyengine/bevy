use crate::details_panel::tick_log::{TickAge, TickLog, LEVELS, LEVEL_LEN};
use alloc::{format, vec::Vec};
use bevy_ecs::change_detection::{Tick, MAX_CHANGE_AGE};
use core::time::Duration;

const FRAME: Duration = Duration::from_nanos(16_666_667);

/// A recorded frame: the tick that was current and the real time elapsed.
#[derive(Clone, Copy)]
struct Frame {
    tick: u32,
    elapsed: Duration,
}

/// Records `frames` frames at 60 fps starting at `start`, advancing the tick by `step(frame)`
/// each frame, and returns what was recorded.
fn record(log: &mut TickLog, start: u32, frames: u32, step: impl Fn(u32) -> u32) -> Vec<Frame> {
    let mut tick = start;
    let mut recorded = Vec::new();
    for frame in 0..frames {
        let elapsed = FRAME * frame;
        log.record(Tick::new(tick), elapsed);
        recorded.push(Frame { tick, elapsed });
        tick = tick.wrapping_add(step(frame));
    }
    recorded
}

fn uneven(frame: u32) -> u32 {
    1 + frame.wrapping_mul(7919) % 97
}

fn age(log: &TickLog, tick: u32, last: Frame) -> Option<TickAge> {
    log.age(Tick::new(tick), Tick::new(last.tick), last.elapsed)
}

fn ago(age: Option<TickAge>) -> Duration {
    match age {
        Some(TickAge::Ago(age)) => age,
        other => panic!("expected an age, found {other:?}"),
    }
}

#[test]
fn the_log_stays_bounded_while_it_covers_hours() {
    let mut log = TickLog::default();
    let frames = record(&mut log, 0, 2_200_000, |_| 3);
    let last = *frames.last().unwrap();

    assert_eq!(log.len(), LEVELS * LEVEL_LEN);
    let Some(TickAge::Over(oldest)) = age(&log, 0, last) else {
        panic!("the first frame should be older than the log");
    };
    assert!(
        oldest > Duration::from_secs(9 * 3600 + 30 * 60),
        "{oldest:?}"
    );
}

#[test]
fn a_recent_tick_is_dated_to_its_frame() {
    let mut log = TickLog::default();
    let frames = record(&mut log, 0, 1_000, uneven);
    let last = *frames.last().unwrap();
    let recent = &frames[frames.len() - LEVEL_LEN..];

    for (back, pair) in recent.windows(2).rev().enumerate() {
        let (older, newer) = (pair[0], pair[1]);
        for tick in older.tick..newer.tick {
            assert_eq!(
                age(&log, tick, last),
                Some(TickAge::Frames(back + 1)),
                "tick {tick}"
            );
        }
    }
}

#[test]
fn the_frame_window_ends_at_the_oldest_per_frame_sample() {
    let mut log = TickLog::default();
    let frames = record(&mut log, 0, 1_000, uneven);
    let last = *frames.last().unwrap();
    let oldest = frames[frames.len() - LEVEL_LEN];

    assert_eq!(age(&log, last.tick, last), Some(TickAge::ThisFrame));
    assert_eq!(
        age(&log, oldest.tick, last),
        Some(TickAge::Frames(LEVEL_LEN - 1))
    );
    assert!(matches!(
        age(&log, oldest.tick - 1, last),
        Some(TickAge::Ago(_))
    ));
}

#[test]
fn an_old_tick_is_dated_within_seven_percent_of_its_age() {
    let mut log = TickLog::default();
    let frames = record(&mut log, 0, 300_000, uneven);
    let last = *frames.last().unwrap();

    for frame in frames.iter().rev().skip(LEVEL_LEN).step_by(97) {
        let truth = last.elapsed - frame.elapsed;
        let estimate = ago(age(&log, frame.tick, last));
        let error = estimate.abs_diff(truth);
        assert!(error * 100 < truth * 7, "{estimate:?} for {truth:?}");
    }
}

#[test]
fn ages_are_the_same_across_tick_wraparound() {
    let mut plain = TickLog::default();
    let mut wrapped = TickLog::default();
    let start = u32::MAX - 5_000;
    let plain_frames = record(&mut plain, 1_000, 400, uneven);
    let wrapped_frames = record(&mut wrapped, start, 400, uneven);
    let (plain_last, wrapped_last) = (
        *plain_frames.last().unwrap(),
        *wrapped_frames.last().unwrap(),
    );

    for offset in (0..plain_last.tick - 1_000 + 50).step_by(13) {
        assert_eq!(
            age(&plain, 1_000 + offset, plain_last),
            age(&wrapped, start.wrapping_add(offset), wrapped_last),
            "offset {offset}"
        );
    }
}

#[test]
fn a_tick_before_the_first_sample_dates_from_it_while_it_is_held() {
    let mut log = TickLog::default();
    let frames = record(&mut log, 100, 600, |_| 10);
    let last = *frames.last().unwrap();

    assert_eq!(
        age(&log, 50, last),
        Some(TickAge::Ago(last.elapsed - frames[0].elapsed))
    );
}

#[test]
fn a_tick_before_the_oldest_sample_reads_over_once_the_first_sample_is_gone() {
    let mut log = TickLog::default();
    let frames = record(&mut log, 100, 2_200_000, |_| 1);
    let last = *frames.last().unwrap();

    let Some(TickAge::Over(oldest)) = age(&log, 50, last) else {
        panic!("history before the oldest sample should be lost");
    };
    assert!(oldest < last.elapsed - frames[0].elapsed);
}

#[test]
fn a_tick_after_the_newest_sample_reads_this_frame() {
    let mut log = TickLog::default();
    let frames = record(&mut log, 100, 10, |_| 10);
    let last = *frames.last().unwrap();

    assert_eq!(
        log.age(
            Tick::new(last.tick + 5),
            Tick::new(last.tick + 10),
            last.elapsed
        ),
        Some(TickAge::ThisFrame)
    );
}

#[test]
fn an_empty_log_dates_nothing() {
    let log = TickLog::default();

    assert_eq!(log.age(Tick::new(5), Tick::new(10), Duration::ZERO), None);
}

#[test]
fn samples_past_the_max_change_age_are_dropped() {
    let mut log = TickLog::default();
    log.record(Tick::new(0), Duration::ZERO);
    log.record(Tick::new(10), Duration::from_secs(1));
    let now = Tick::new(MAX_CHANGE_AGE + 5);
    log.record(now, Duration::from_secs(60));

    assert_eq!(log.len(), 2);
    assert_eq!(
        log.age(Tick::new(5), now, Duration::from_secs(60)),
        Some(TickAge::Over(Duration::from_secs(59)))
    );
}

#[test]
fn ages_read_in_short_units() {
    let read = |age: TickAge| format!("{age}");

    assert_eq!(read(TickAge::ThisFrame), "this frame");
    assert_eq!(read(TickAge::Frames(1)), "1 frame ago");
    assert_eq!(read(TickAge::Frames(12)), "12 frames ago");
    assert_eq!(read(TickAge::Ago(Duration::from_millis(840))), "840ms ago");
    assert_eq!(read(TickAge::Ago(Duration::from_millis(3_490))), "3.4s ago");
    assert_eq!(read(TickAge::Ago(Duration::from_millis(42_900))), "42s ago");
    assert_eq!(read(TickAge::Ago(Duration::from_secs(134))), "2m 14s ago");
    assert_eq!(read(TickAge::Ago(Duration::from_secs(11_100))), "3h 5m ago");
    assert_eq!(
        read(TickAge::Over(Duration::from_secs(3 * 3600))),
        "over 3h 0m ago"
    );
}

#[test]
fn samples_recorded_after_now_are_left_out() {
    let mut log = TickLog::default();
    let frames = record(&mut log, 0, 40, |_| 10);
    let read = frames[20];
    assert_eq!(age(&log, frames[19].tick, read), Some(TickAge::Frames(1)));
    assert_eq!(
        age(&log, frames[18].tick + 1, read),
        Some(TickAge::Frames(2))
    );
}

#[test]
fn a_coarser_sample_is_not_this_frame_when_every_per_frame_sample_is_after_now() {
    let mut log = TickLog::default();
    let frames = record(&mut log, 0, LEVEL_LEN as u32 + 8, |_| 10);
    let read = frames[7];
    let newest_coarser = frames[6];

    assert_eq!(
        age(&log, newest_coarser.tick, read),
        Some(TickAge::Ago(read.elapsed - newest_coarser.elapsed))
    );
    assert!(matches!(
        age(&log, newest_coarser.tick - 5, read),
        Some(TickAge::Ago(_))
    ));
}
