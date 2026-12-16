//! Schedule tick logic: is an automatic snapshot due?
//!
//! Pure logic, no clock reads — `now` and the last snapshot time are passed
//! in, so tests are deterministic and clock-skew handling is explicit.

/// The schedule decision for a tick.
#[derive(Debug, PartialEq)]
pub enum Due {
    Yes,
    No {
        /// Next epoch second at which the run becomes due.
        next_due_epoch: i64,
    },
}

pub fn is_due(
    last_auto_epoch: Option<i64>,
    now: i64,
    interval_minutes: u32,
) -> Result<Due, String> {
    if interval_minutes == 0 {
        return Err("interval_minutes must be >= 1".to_string());
    }
    match last_auto_epoch {
        None => Ok(Due::Yes),
        Some(t) if t > now => Err(format!(
            "clock skew: the latest automatic snapshot timestamp ({t}) is in the future \
             (now={now}); refusing to schedule until clocks agree — check NTP and the \
             snapshot name timestamps"
        )),
        Some(t) => {
            let next = t + i64::from(interval_minutes) * 60;
            if now >= next {
                Ok(Due::Yes)
            } else {
                Ok(Due::No {
                    next_due_epoch: next,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_history_means_due() {
        assert_eq!(is_due(None, 1_000, 60).expect("ok"), Due::Yes);
    }

    #[test]
    fn within_interval_not_due_with_next_time() {
        let d = is_due(Some(1_000), 1_500, 60).expect("ok");
        assert_eq!(
            d,
            Due::No {
                next_due_epoch: 1_000 + 3_600
            }
        );
    }

    #[test]
    fn past_interval_is_due() {
        assert_eq!(is_due(Some(1_000), 1_000 + 3_600, 60).expect("ok"), Due::Yes);
        assert_eq!(
            is_due(Some(1_000), 1_000 + 3_600 + 1, 60).expect("ok"),
            Due::Yes
        );
    }

    #[test]
    fn future_snapshot_is_clock_skew_error() {
        let e = is_due(Some(2_000), 1_000, 60).expect_err("must refuse");
        assert!(e.contains("clock skew"), "{e}");
    }

    #[test]
    fn zero_interval_rejected() {
        assert!(is_due(None, 0, 0).is_err());
    }
}
