//! A token bucket: `capacity` messages at once, refilled over `per_ms`.

#[derive(Clone, Copy, Debug)]
pub struct Bucket {
    tokens: f64,
    at: i64,
}

impl Bucket {
    pub fn full(capacity: u32, now: i64) -> Self {
        Self {
            tokens: f64::from(capacity),
            at: now,
        }
    }

    /// Takes a token; false when none is left. A refused message costs nothing.
    pub fn take(&mut self, capacity: u32, per_ms: i64, now: i64) -> bool {
        let capacity = f64::from(capacity);
        let elapsed = now.saturating_sub(self.at).max(0) as f64;
        self.tokens = (self.tokens + elapsed * capacity / per_ms.max(1) as f64).min(capacity);
        self.at = now;
        if self.tokens < 1.0 {
            return false;
        }
        self.tokens -= 1.0;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_burst_empties_the_bucket_and_time_refills_it() {
        let mut bucket = Bucket::full(3, 0);
        let burst: Vec<bool> = (0..5).map(|_| bucket.take(3, 3000, 0)).collect();
        assert_eq!(burst, [true, true, true, false, false]);
        // One token a second.
        assert!(!bucket.take(3, 3000, 900));
        assert!(bucket.take(3, 3000, 1000));
        assert!(!bucket.take(3, 3000, 1000));
        // Never more than the capacity.
        let later: Vec<bool> = (0..4).map(|_| bucket.take(3, 3000, 100_000)).collect();
        assert_eq!(later, [true, true, true, false]);
    }
}
