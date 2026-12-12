//! Keeps the computer from going to sleep while the app is connected to an
//! ECU, and says when the battery is running low.
//!
//! A laptop that sleeps in the middle of a recording leaves a gap in it, and
//! a flat battery ends it. Only Windows is handled; elsewhere nothing
//! happens.

/// Below this share of battery, on battery power, the tuner is warned.
pub const LOW_BATTERY_PERCENT: u8 = 20;

/// While one of these exists, Windows is asked not to sleep. Make it on
/// the thread that should hold it; dropping it lets the computer sleep again.
pub struct Awake(());

impl Awake {
    pub fn new() -> Self {
        #[cfg(windows)]
        // SAFETY: a plain call with flags and no pointers.
        unsafe {
            use windows_sys::Win32::System::Power::{
                ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
            };
            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED);
        }
        Self(())
    }
}

impl Default for Awake {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        #[cfg(windows)]
        // SAFETY: a plain call with flags and no pointers.
        unsafe {
            use windows_sys::Win32::System::Power::{ES_CONTINUOUS, SetThreadExecutionState};
            SetThreadExecutionState(ES_CONTINUOUS);
        }
    }
}

/// The battery's charge in percent when the computer is running on it,
/// or `None` when it is plugged in, has no battery or cannot say.
pub fn on_battery() -> Option<u8> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
        let mut status = SYSTEM_POWER_STATUS {
            ACLineStatus: 0,
            BatteryFlag: 0,
            BatteryLifePercent: 0,
            SystemStatusFlag: 0,
            BatteryLifeTime: 0,
            BatteryFullLifeTime: 0,
        };
        // SAFETY: the pointer is to a struct of the size the call expects.
        let worked = unsafe { GetSystemPowerStatus(&mut status) } != 0;
        // ACLineStatus 0 is off the mains; BatteryLifePercent 255 is unknown.
        if worked && status.ACLineStatus == 0 && status.BatteryLifePercent <= 100 {
            return Some(status.BatteryLifePercent);
        }
    }
    None
}

/// Whether `percent` on battery is low enough to warn about.
pub fn is_low(percent: Option<u8>) -> bool {
    percent.is_some_and(|percent| percent < LOW_BATTERY_PERCENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_low_battery_is_warned_about() {
        assert!(is_low(Some(19)));
        assert!(!is_low(Some(20)));
        assert!(!is_low(None), "plugged in or no battery");
    }

    #[test]
    fn holding_awake_and_letting_go_is_safe_anywhere() {
        let held = Awake::new();
        drop(held);
        let _ = on_battery();
    }
}
