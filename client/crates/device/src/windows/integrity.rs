//! Integrity levels, the rule User Interface Privilege Isolation applies to input between processes.

/// A mandatory integrity level, the last sub-authority of the label SID (`SECURITY_MANDATORY_*_RID`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct IntegrityLevel(pub u32);

impl IntegrityLevel {
    pub const MEDIUM: IntegrityLevel = IntegrityLevel(0x2000);
}

/// Whether a process at `ours` can put input into one at `target`; `None` is a process whose level cannot even be read,
/// which from a normal process means one of another user or the system, and those refuse input as well.
pub fn accepts_input_from(target: Option<IntegrityLevel>, ours: IntegrityLevel) -> bool {
    target.is_some_and(|target| target <= ours)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOW: IntegrityLevel = IntegrityLevel(0x1000);
    const HIGH: IntegrityLevel = IntegrityLevel(0x3000);
    const SYSTEM: IntegrityLevel = IntegrityLevel(0x4000);

    #[test]
    fn a_normal_process_controls_normal_and_low_ones_but_not_elevated_ones() {
        let ours = IntegrityLevel::MEDIUM;
        assert!(accepts_input_from(Some(IntegrityLevel::MEDIUM), ours));
        assert!(accepts_input_from(Some(LOW), ours));
        assert!(!accepts_input_from(Some(HIGH), ours));
        assert!(!accepts_input_from(None, ours));
    }

    #[test]
    fn an_elevated_process_controls_elevated_ones_but_not_system_ones() {
        assert!(accepts_input_from(Some(HIGH), HIGH));
        assert!(!accepts_input_from(Some(SYSTEM), HIGH));
    }
}
