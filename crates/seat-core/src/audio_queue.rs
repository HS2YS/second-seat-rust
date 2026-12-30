use std::collections::VecDeque;

pub const RATE: usize = 48_000;
pub const WAYS: usize = 2;
pub const MS: usize = RATE / 1000;
pub const INITIAL_SPARE: usize = 12 * MS;
pub const MOST: usize = 40 * MS;
pub const STEP_SPARE: usize = 3 * MS;
pub const JUMP_LIMIT: usize = 60 * MS;

#[derive(Debug)]
pub struct Queue {
    sound: VecDeque<f32>,
    playing: bool,
    starved: bool,
    spare: usize,
    lowest: usize,
    beats: usize,
    step: i32,
    gaps: u32,
    jumps: u32,
    trims: u32,
}

pub type AudioQueue = Queue;

impl Default for Queue {
    fn default() -> Self {
        Self::new()
    }
}

impl Queue {
    pub fn new() -> Self {
        Self {
            sound: VecDeque::new(),
            playing: false,
            starved: false,
            spare: INITIAL_SPARE,
            lowest: usize::MAX,
            beats: 0,
            step: 0,
            gaps: 0,
            jumps: 0,
            trims: 0,
        }
    }

    pub fn put(&mut self, samples: &[f32]) {
        let usable = samples.len() - (samples.len() % WAYS);
        if self.starved && !self.playing {
            self.spare = MOST.min(self.spare + STEP_SPARE);
            self.gaps += 1;
        }
        self.starved = false;
        self.sound.extend(&samples[..usable]);
    }

    pub fn rest(&mut self) {
        self.starved = false;
    }

    pub fn spare_frames(&self) -> usize {
        self.spare
    }

    pub fn buffered_frames(&self) -> usize {
        self.sound.len() / WAYS
    }

    pub fn cushion_ms(&self) -> usize {
        self.spare / MS
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn is_starved(&self) -> bool {
        self.starved
    }

    pub fn gaps(&self) -> u32 {
        self.gaps
    }

    pub fn jumps(&self) -> u32 {
        self.jumps
    }

    pub fn trims(&self) -> u32 {
        self.trims
    }

    pub fn take_stats(&mut self) -> (u32, u32, u32) {
        let stats = (self.gaps, self.jumps, self.trims);
        self.gaps = 0;
        self.jumps = 0;
        self.trims = 0;
        stats
    }

    pub fn take(&mut self, out: &mut [f32], need: usize) {
        let need = need.min(out.len() / WAYS);
        if need == 0 {
            return;
        }
        let mut got = 0;
        if !self.playing && self.buffered_frames() >= need + self.spare {
            self.playing = true;
            self.lowest = usize::MAX;
            self.beats = 0;
            self.step = 0;
            let extra = self.buffered_frames() - need - self.spare;
            if extra > 0 {
                self.drop_frames(extra);
            }
        }
        if self.playing {
            let have = self.buffered_frames();
            if have > need + self.spare + JUMP_LIMIT {
                self.drop_frames(have - need - self.spare);
                self.jumps += 1;
            }
            let have = self.buffered_frames();
            if have <= need {
                got = have;
                for (dst, &src) in out[..got * WAYS].iter_mut().zip(self.sound.iter()) {
                    *dst = src;
                }
                self.sound.clear();
                self.playing = false;
                self.starved = true;
                let fade = got.min(MS);
                for i in 0..fade {
                    let factor = i as f32 / fade as f32;
                    for w in 0..WAYS {
                        out[(got - 1 - i) * WAYS + w] *= factor;
                    }
                }
            } else {
                let use_frames = (need as isize + self.step as isize) as usize;
                got = need;
                for i in 0..need {
                    let part = (i + 1) as f32 / need as f32;
                    let idx_b = (i as isize + self.step as isize).max(0) as usize;
                    for w in 0..WAYS {
                        let a = self.sound[i * WAYS + w];
                        let b = if self.step != 0 {
                            self.sound[idx_b * WAYS + w]
                        } else {
                            a
                        };
                        out[i * WAYS + w] = a + (b - a) * part;
                    }
                }
                self.drop_frames(use_frames);
                if self.step != 0 {
                    self.trims += 1;
                }
                self.lowest = self.lowest.min(self.buffered_frames());
                self.beats += 1;
                if self.beats == 100 {
                    self.step = if self.lowest > self.spare + 2 * MS {
                        1
                    } else if self.lowest < self.spare / 2 {
                        -1
                    } else {
                        0
                    };
                    self.beats = 0;
                    self.lowest = usize::MAX;
                }
            }
        }
        out[got * WAYS..need * WAYS].fill(0.0);
    }

    fn drop_frames(&mut self, frames: usize) {
        self.sound.drain(..frames * WAYS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames_of(count: usize, value: f32) -> Vec<f32> {
        vec![value; count * WAYS]
    }

    #[test]
    fn waits_for_spare_before_playing_and_drops_excess() {
        let mut q = Queue::new();
        assert_eq!(q.spare_frames(), INITIAL_SPARE);
        assert!(!q.is_playing());

        let need = 10 * MS;
        q.put(&frames_of(need + INITIAL_SPARE - 1, 0.5));
        let mut out = vec![1.0_f32; need * WAYS];
        q.take(&mut out, need);
        assert!(!q.is_playing());
        assert!(out.iter().all(|&s| s == 0.0));

        // Add enough frames to exceed need + spare by 5 ms; excess is dropped on start.
        q.put(&frames_of(5 * MS + 1, 0.5));
        q.take(&mut out, need);
        assert!(q.is_playing());
        assert_eq!(q.buffered_frames(), INITIAL_SPARE);
        assert!(out.iter().all(|&s| (s - 0.5).abs() < 1e-6));
    }

    #[test]
    fn starvation_fades_out_and_real_gap_grows_spare() {
        let mut q = Queue::new();
        let need = 10 * MS;
        q.put(&frames_of(need + INITIAL_SPARE, 1.0));
        let mut out = vec![0.0_f32; need * WAYS];
        q.take(&mut out, need);
        assert!(q.is_playing());

        // Next take sees remaining 12 ms > 10 ms need -> consumes 10 ms, leaves 2 ms.
        q.take(&mut out, need);
        assert!(q.is_playing());
        assert_eq!(q.buffered_frames(), 2 * MS);

        // Next take sees 2 ms <= 10 ms -> starves, fades out trailing MS frames, zero-fills rest.
        q.take(&mut out, need);
        assert!(!q.is_playing());
        assert!(q.is_starved());
        assert_eq!(out[(2 * MS - 1) * WAYS], 0.0);
        assert!((out[(2 * MS - 2) * WAYS] - (1.0 / MS as f32)).abs() < 1e-6);
        assert!(out[2 * MS * WAYS..].iter().all(|&s| s == 0.0));

        // Putting new audio while starved widens spare and increments gaps.
        q.put(&frames_of(MS, 0.25));
        assert!(!q.is_starved());
        assert_eq!(q.gaps(), 1);
        assert_eq!(q.spare_frames(), INITIAL_SPARE + STEP_SPARE);

        // Calling rest() after starvation clears starved without growing spare on next put().
        let mut q2 = Queue::new();
        q2.put(&frames_of(need + INITIAL_SPARE, 1.0));
        q2.take(&mut out, need);
        q2.take(&mut out, need);
        q2.take(&mut out, need);
        assert!(q2.is_starved());
        q2.rest();
        assert!(!q2.is_starved());
        q2.put(&frames_of(MS, 0.5));
        assert_eq!(q2.gaps(), 0);
        assert_eq!(q2.spare_frames(), INITIAL_SPARE);
    }

    #[test]
    fn jump_limit_drops_backlog_and_caps_spare() {
        let mut q = Queue::new();
        let need = 10 * MS;
        q.put(&frames_of(need + INITIAL_SPARE, 0.5));
        let mut out = vec![0.0_f32; need * WAYS];
        q.take(&mut out, need);
        assert!(q.is_playing());

        q.put(&frames_of(need + JUMP_LIMIT + 5 * MS, 0.5));
        q.take(&mut out, need);
        assert_eq!(q.jumps(), 1);
        assert_eq!(q.buffered_frames(), INITIAL_SPARE);
    }

    #[test]
    fn drift_trim_adjusts_after_hundred_beats() {
        let mut q = Queue::new();
        let need = 10 * MS;
        q.put(&frames_of(need + INITIAL_SPARE, 1.0));
        let mut out = vec![0.0_f32; need * WAYS];
        // Beat 1 starts playback with lowest = INITIAL_SPARE.
        q.take(&mut out, need);
        for _ in 0..99 {
            q.put(&frames_of(need, 1.0));
            q.take(&mut out, need);
        }
        assert_eq!(q.trims(), 0);

        // Next 100-beat window with reserve > spare + 2*MS sets step = +1.
        q.put(&frames_of(4 * MS, 1.0));
        for _ in 0..100 {
            q.put(&frames_of(need, 1.0));
            q.take(&mut out, need);
        }
        assert_eq!(q.trims(), 0);

        q.put(&frames_of(need, 1.0));
        q.take(&mut out, need);
        assert_eq!(q.trims(), 1);
        assert_eq!(q.take_stats(), (0, 0, 1));
        assert_eq!(q.trims(), 0);

        // Negative drift: window with reserve < spare / 2 sets step = -1.
        let mut q_low = Queue::new();
        q_low.put(&frames_of(need + INITIAL_SPARE, 1.0));
        q_low.take(&mut out, need);
        for _ in 0..99 {
            q_low.put(&frames_of(need, 1.0));
            q_low.take(&mut out, need);
        }
        q_low.put(&frames_of(need - 8 * MS, 1.0));
        q_low.take(&mut out, need);
        for _ in 0..99 {
            q_low.put(&frames_of(need, 1.0));
            q_low.take(&mut out, need);
        }
        assert_eq!(q_low.trims(), 0);

        q_low.put(&frames_of(need, 1.0));
        q_low.take(&mut out, need);
        assert_eq!(q_low.trims(), 1);
        assert_eq!(q_low.buffered_frames(), 4 * MS + 1);
    }
}
