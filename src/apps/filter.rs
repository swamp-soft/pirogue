//! Shared, explicit evidence filters. Unknown activity is not evidence that
//! an app has been unused. Partial scans are never used to judge size gaps.
use super::Program;

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    Large,
    Missing,
    Measurable,
    Measured,
    Difference,
    Old,
    Unknown,
    Recent,
}

impl Filter {
    pub const ALL: [Self; 9] = [
        Self::All,
        Self::Large,
        Self::Missing,
        Self::Measurable,
        Self::Measured,
        Self::Difference,
        Self::Old,
        Self::Unknown,
        Self::Recent,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Large => "large",
            Self::Missing => "missing-size",
            Self::Measurable => "measurable",
            Self::Measured => "measured",
            Self::Difference => "gap",
            Self::Old => "older",
            Self::Unknown => "unknown-use",
            Self::Recent => "recent",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All apps",
            Self::Large => "1 GiB or more",
            Self::Missing => "Size unknown",
            Self::Measurable => "Can measure",
            Self::Measured => "Measured",
            Self::Difference => "Large size gap",
            Self::Old => "Used 90d+ ago",
            Self::Unknown => "Use unknown",
            Self::Recent => "Last 30 days",
        }
    }

    pub fn help(self) -> &'static str {
        match self {
            Self::All => "All matching installed applications and packages.",
            Self::Large => "At least 1 GiB measured on disk or reported by the installer.",
            Self::Missing => "No reported size or complete measurement.",
            Self::Measurable => {
                "An install folder or file list is known. Permissions may still prevent measurement."
            }
            Self::Measured => "Includes partial scans. A tilde marks incomplete totals.",
            Self::Difference => {
                "Complete measurement differs from the installer by at least 32 MiB and 20%. Shared files can contribute."
            }
            Self::Old => {
                "Last recorded activity was at least 90 days ago. Other launches may be missing."
            }
            Self::Unknown => "No matching activity. The app may still be in use.",
            Self::Recent => "Local evidence of install or update in the past 30 days.",
        }
    }

    pub fn matches(self, app: &Program, now: i64) -> bool {
        const DAY: i64 = 86_400;
        match self {
            Self::All => true,
            Self::Large => app.size().is_some_and(|size| size >= 1 << 30),
            Self::Missing => app.size().is_none(),
            Self::Measurable => app.can_measure(),
            Self::Measured => app.measured.is_some(),
            Self::Difference => app.gap().is_some_and(|delta| {
                delta >= 32 << 20 && delta.saturating_mul(5) >= app.reported.unwrap_or_default()
            }),
            Self::Old => app
                .last_used
                .as_ref()
                .is_some_and(|e| e.unix > 0 && e.unix <= now.saturating_sub(90 * DAY)),
            Self::Unknown => app.last_used.is_none(),
            Self::Recent => [&app.first_install, &app.updated]
                .into_iter()
                .flatten()
                .any(|e| (now.saturating_sub(30 * DAY)..=now).contains(&e.unix)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::{Evidence, Measurement, Sort};

    #[test]
    fn activity_is_not_inferred_from_an_absence() {
        let mut a = Program::default();
        let now = 1_800_000_000;
        assert!(Filter::Unknown.matches(&a, now));
        assert!(!Filter::Old.matches(&a, now));
        let mut event = Evidence {
            unix: now - 90 * 86400,
            source: "test",
        };
        a.last_used = Some(event.clone());
        assert!(Filter::Old.matches(&a, now));
        assert!(!Filter::Unknown.matches(&a, now));
        assert!(!Filter::Recent.matches(&a, now));
        event.unix = now - 86400;
        a.first_install = Some(event);
        assert!(Filter::Recent.matches(&a, now));
    }

    #[test]
    fn partial_scans_do_not_create_false_gaps() {
        let mut a = Program {
            reported: Some(1 << 30),
            measured: Some(Measurement {
                allocated: 33 << 20,
                logical: 30 << 20,
                files: 91,
                partial: true,
                scope: "test",
            }),
            ..Default::default()
        };
        assert!(Filter::Large.matches(&a, 0));
        assert!(Filter::Measured.matches(&a, 0));
        assert!(!Filter::Difference.matches(&a, 0));
        assert_eq!(a.gap(), None);
        a.measured.as_mut().unwrap().partial = false;
        assert_eq!(a.gap(), Some(991 << 20));
        assert!(Filter::Difference.matches(&a, 0));
        assert!(!Filter::Large.matches(&a, 0));
        for asc in [false, true] {
            assert!(Sort::Gap.compare(&a, &Program::default(), asc).is_lt());
        }
        a.reported = Some(40 << 20);
        assert!(!Filter::Difference.matches(&a, 0));
        a.reported = Some(28 << 20);
        assert!(!Filter::Difference.matches(&a, 0));
    }
}
