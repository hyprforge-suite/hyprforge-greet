//! The ⏻ on the login screen: what logind will let this session do to the
//! machine, and doing it.
//!
//! Two rules decide everything here, and both fail toward doing nothing.
//!
//! **Offer only what logind says `yes` to.** Not `challenge`: there is no
//! polkit agent before anybody has logged in, and the call goes out
//! non-interactively, so logind would refuse it anyway. A logind that is
//! not running or not answering offers nothing, and with nothing offered
//! there is no ⏻ at all — never an error on a screen where nobody can act
//! on one.
//!
//! **Only a session logind calls `greeter` switches the machine off.** In
//! the nested test rig the greeter runs inside its owner's own session,
//! where logind answers `yes` for the owner, so a click on Shut down would
//! really switch the owner's machine off. Anywhere else the greeter says
//! what it would have done, and does nothing.

use hyprforge_authui::scene::PowerAction;
use hyprforge_power::{machine, LogindBackend, MachineAction, MachineBackend, MachineError};
use std::time::Duration;

/// What the login screen asks logind about, in menu order. Suspend and
/// Hibernate are deliberately absent: they wait on the suite-wide sleep
/// design. They would go here and in the two `None` arms of [`machine()`].
pub const ASKED: [MachineAction; 2] = [MachineAction::Reboot, MachineAction::PowerOff];

/// How often logind is asked again. A greeter can sit for days, and
/// another session logging in or out changes the answer.
pub const EVERY: Duration = Duration::from_secs(60);

/// What logind is asked to do for a row. Each arm is pinned by a test: a
/// swapped pair would reboot the machine from the Shut down row.
pub fn machine(action: PowerAction) -> Option<MachineAction> {
    match action {
        PowerAction::Reboot => Some(MachineAction::Reboot),
        PowerAction::PowerOff => Some(MachineAction::PowerOff),
        PowerAction::Suspend | PowerAction::Hibernate => None,
    }
}

/// The rows for what logind allowed: [`machine()`] the other way, order kept.
pub fn offered(allowed: &[MachineAction]) -> Vec<PowerAction> {
    allowed
        .iter()
        .filter_map(|asked| PowerAction::ALL.into_iter().find(|row| machine(*row) == Some(*asked)))
        .collect()
}

/// Only a session logind calls "greeter" switches the machine off. Anything
/// else (the nested rig, an unknown session, no answer) only rehearses.
pub fn acts_for_real(class: Option<&str>) -> bool {
    class == Some("greeter")
}

/// What became of a request.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// logind was asked to do it.
    Done,
    /// This is not a login-screen session, so nothing was asked of logind.
    Rehearsed { class: Option<String> },
    /// The row names nothing this screen can do.
    NotOffered,
    /// logind did not answer (not running, or not within the bound).
    NoAnswer(String),
    /// logind answered, and refused.
    Refused(String),
}

/// The decision and the call, over any backend so a test can watch it with
/// a mock that switches nothing off.
pub async fn carry_out<B: MachineBackend + ?Sized>(backend: &B, action: PowerAction) -> Outcome {
    let Some(machine_action) = machine(action) else {
        return Outcome::NotOffered;
    };
    // An error is "could not tell", which is not "greeter".
    let class = backend.session_class().await.ok();
    if !acts_for_real(class.as_deref()) {
        return Outcome::Rehearsed { class };
    }
    match backend.perform(machine_action).await {
        Ok(()) => Outcome::Done,
        Err(e) => failure(e),
    }
}

/// Which of "didn't answer" and "refused" an error is, so the journal says
/// the right one.
fn failure(e: MachineError) -> Outcome {
    match e {
        MachineError::Unavailable | MachineError::TimedOut(_) => Outcome::NoAnswer(e.to_string()),
        MachineError::Refused(why) => Outcome::Refused(why),
    }
}

/// Asks logind which rows to offer. Never an error: a logind that cannot
/// be reached offers nothing.
pub async fn ask() -> Vec<PowerAction> {
    let Ok(backend) = LogindBackend::connect().await else {
        return Vec::new();
    };
    offered(&machine::allowed_now(&backend, &ASKED).await)
}

/// Does what the person chose, or says what it would have done. Reaches
/// the journal through stderr, as the lock's does.
pub async fn perform(action: PowerAction) {
    let backend = match LogindBackend::connect().await {
        Ok(backend) => backend,
        Err(e) => {
            eprintln!("power: systemd-logind didn't answer ({e}), so {} was not done", action.label());
            return;
        }
    };
    match carry_out(&backend, action).await {
        Outcome::Done => {}
        Outcome::Rehearsed { class } => eprintln!(
            "power: would {} now (this is not a login-screen session: {class:?}), so nothing happens",
            action.label()
        ),
        Outcome::NotOffered => eprintln!("power: {} is not offered here", action.label()),
        Outcome::NoAnswer(why) => {
            eprintln!("power: logind didn't answer for {} ({why}), so it was not done", action.label())
        }
        Outcome::Refused(why) => eprintln!("power: logind refused {}: {why}", action.label()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyprforge_power::backend::mock::MockMachine;

    #[test]
    fn the_login_screen_offers_restart_and_shut_down_and_never_sleep() {
        assert_eq!(
            offered(&MachineAction::ALL),
            vec![PowerAction::Reboot, PowerAction::PowerOff]
        );
        assert!(!ASKED.contains(&MachineAction::Suspend));
        assert!(!ASKED.contains(&MachineAction::Hibernate));
    }

    #[test]
    fn each_row_asks_logind_for_the_action_it_names() {
        assert_eq!(machine(PowerAction::Reboot), Some(MachineAction::Reboot));
        assert_eq!(machine(PowerAction::PowerOff), Some(MachineAction::PowerOff));
        assert_eq!(machine(PowerAction::Suspend), None);
        assert_eq!(machine(PowerAction::Hibernate), None);
    }

    #[test]
    fn only_a_greeter_session_switches_the_machine_off_and_a_nested_test_only_rehearses() {
        assert!(acts_for_real(Some("greeter")));
        for class in [Some("user"), Some("lock-screen"), Some(""), None] {
            assert!(!acts_for_real(class), "{class:?}");
        }
    }

    #[tokio::test]
    async fn a_greeter_session_is_the_only_one_logind_is_asked_to_act_in() {
        for (class, acts) in [
            (Some("greeter"), true),
            (Some("user"), false),
            (Some("lock-screen"), false),
            (Some(""), false),
            // logind could not say which session this is.
            (None, false),
        ] {
            for action in [PowerAction::Reboot, PowerAction::PowerOff] {
                let backend = MockMachine::new();
                *backend.class.lock().unwrap() = class.map(str::to_string);
                let outcome = carry_out(&backend, action).await;
                let performed = backend.performed.lock().unwrap().clone();
                if acts {
                    assert_eq!(outcome, Outcome::Done);
                    assert_eq!(performed, vec![machine(action).unwrap()]);
                } else {
                    assert!(matches!(outcome, Outcome::Rehearsed { .. }), "{class:?}");
                    assert!(performed.is_empty(), "acted in a {class:?} session");
                }
            }
        }
    }

    #[tokio::test]
    async fn a_logind_that_cannot_tell_the_session_never_acts() {
        let backend = MockMachine::new();
        *backend.error.lock().unwrap() = Some(MachineError::Unavailable);
        let outcome = carry_out(&backend, PowerAction::PowerOff).await;
        assert_eq!(outcome, Outcome::Rehearsed { class: None });
        assert!(backend.performed.lock().unwrap().is_empty());
    }

    #[test]
    fn a_refusal_and_a_silence_are_told_apart() {
        assert_eq!(
            failure(MachineError::Refused("Access denied".into())),
            Outcome::Refused("Access denied".into())
        );
        assert!(matches!(failure(MachineError::Unavailable), Outcome::NoAnswer(_)));
        let timed_out = MachineError::TimedOut(Duration::from_secs(5));
        assert!(matches!(failure(timed_out), Outcome::NoAnswer(_)));
    }

    #[tokio::test]
    async fn a_row_the_login_screen_does_not_have_asks_logind_nothing() {
        let backend = MockMachine::new();
        *backend.class.lock().unwrap() = Some("greeter".into());
        for action in [PowerAction::Suspend, PowerAction::Hibernate] {
            assert_eq!(carry_out(&backend, action).await, Outcome::NotOffered);
        }
        assert!(backend.performed.lock().unwrap().is_empty());
    }
}
