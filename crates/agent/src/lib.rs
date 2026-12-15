use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

pub const MAX_STEPS: usize = 50;
pub const MAX_REPEATS: usize = 3;
pub const APPROVAL_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
pub enum Action {
    Click { x: f64, y: f64 },
    Type { text: String },
    Scroll { lines: i32 },
    Press { key: String },
    Done { text: String },
}

impl Action {
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Click { x, y } => {
                if !x.is_finite()
                    || !y.is_finite()
                    || !(0.0..=1.0).contains(x)
                    || !(0.0..=1.0).contains(y)
                {
                    return Err("Click coordinates must be finite and between 0 and 1.".into());
                }
            }
            Self::Press { key } => {
                if !matches!(key.as_str(), "enter" | "tab" | "escape" | "backspace") {
                    return Err("Key must be enter, tab, escape, or backspace.".into());
                }
            }
            Self::Type { .. } | Self::Scroll { .. } | Self::Done { .. } => {}
        }
        Ok(())
    }

    pub fn label(&self) -> String {
        match self {
            Self::Click { x, y } => format!("Click at normalized coordinates ({x}, {y})"),
            Self::Type { text } => format!("Type \"{}\"", visible(text)),
            Self::Scroll { lines } => {
                if *lines >= 0 {
                    format!("Scroll down {lines} lines")
                } else {
                    format!("Scroll up {} lines", lines.unsigned_abs())
                }
            }
            Self::Press { key } => format!("Press \"{}\"", visible(key)),
            Self::Done { text } => format!("Done: \"{}\"", visible(text)),
        }
    }
}

fn visible(text: &str) -> String {
    text.chars().flat_map(char::escape_default).collect()
}

struct Pending {
    action: Action,
    proposed_at: Instant,
}

pub struct Session {
    task: String,
    dry_run: bool,
    pending: Option<Pending>,
    history: Vec<String>,
    steps: usize,
    last_approved: Option<Action>,
    repeats: usize,
    stopped: bool,
}

impl Session {
    pub fn new(task: String, dry_run: bool) -> Self {
        Self {
            task,
            dry_run,
            pending: None,
            history: Vec::new(),
            steps: 0,
            last_approved: None,
            repeats: 0,
            stopped: false,
        }
    }

    pub fn propose(&mut self, action: Action) -> Result<(), String> {
        if self.stopped {
            return Err("Session is stopped.".into());
        }
        action.validate()?;
        if self.steps >= MAX_STEPS {
            return Err(format!("Session reached the limit of {MAX_STEPS} steps."));
        }
        if self.pending().is_some() {
            return Err("An action is already waiting for approval.".into());
        }
        if self.last_approved.as_ref() == Some(&action) && self.repeats >= MAX_REPEATS {
            return Err(format!(
                "The same action cannot repeat more than {MAX_REPEATS} times."
            ));
        }
        self.pending = Some(Pending {
            action,
            proposed_at: Instant::now(),
        });
        Ok(())
    }

    pub fn approve(&mut self) -> Result<Action, String> {
        if self.stopped {
            return Err("Session is stopped.".into());
        }
        let pending = self
            .pending
            .take()
            .ok_or_else(|| "No action is waiting for approval.".to_string())?;
        if pending.proposed_at.elapsed() >= APPROVAL_TIMEOUT {
            return Err("Approval expired. Propose the action again.".into());
        }
        if self.last_approved.as_ref() == Some(&pending.action) {
            self.repeats += 1;
        } else {
            self.repeats = 1;
        }
        self.steps += 1;
        self.last_approved = Some(pending.action.clone());
        Ok(pending.action)
    }

    pub fn pending(&self) -> Option<&Action> {
        self.pending
            .as_ref()
            .filter(|pending| pending.proposed_at.elapsed() < APPROVAL_TIMEOUT)
            .map(|pending| &pending.action)
    }

    pub fn history(&self) -> &[String] {
        &self.history
    }

    pub fn task(&self) -> &str {
        &self.task
    }

    pub fn record_success(&mut self, action: &Action) {
        let prefix = if self.dry_run { "Dry run: " } else { "" };
        self.history.push(format!("{prefix}{}", action.label()));
    }

    pub fn stop(&mut self) {
        self.pending = None;
        self.stopped = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> Session {
        Session::new("Test task".into(), false)
    }

    fn press(key: &str) -> Action {
        Action::Press { key: key.into() }
    }

    #[test]
    fn actions_use_lowercase_internal_tags() {
        let cases = [
            (
                Action::Click { x: 0.25, y: 0.75 },
                serde_json::json!({"action": "click", "x": 0.25, "y": 0.75}),
            ),
            (
                Action::Type {
                    text: "hello".into(),
                },
                serde_json::json!({"action": "type", "text": "hello"}),
            ),
            (
                Action::Scroll { lines: -2 },
                serde_json::json!({"action": "scroll", "lines": -2}),
            ),
            (
                press("enter"),
                serde_json::json!({"action": "press", "key": "enter"}),
            ),
            (
                Action::Done {
                    text: "Finished".into(),
                },
                serde_json::json!({"action": "done", "text": "Finished"}),
            ),
        ];
        for (action, json) in cases {
            assert_eq!(serde_json::to_value(&action).unwrap(), json);
            assert_eq!(serde_json::from_value::<Action>(json).unwrap(), action);
        }
    }

    #[test]
    fn click_validation_rejects_invalid_coordinates_on_either_axis() {
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.01, 1.01] {
            assert!(Action::Click { x: value, y: 0.5 }.validate().is_err());
            assert!(Action::Click { x: 0.5, y: value }.validate().is_err());
        }
        assert!(Action::Click { x: 0.0, y: 1.0 }.validate().is_ok());
    }

    #[test]
    fn only_supported_keys_are_valid() {
        for key in ["enter", "tab", "escape", "backspace"] {
            assert!(press(key).validate().is_ok());
        }
        for key in ["", "Enter", "ctrl+c", "enter\n"] {
            assert!(press(key).validate().is_err());
        }
    }

    #[test]
    fn labels_escape_hidden_characters_and_delimiters() {
        let text = "a\n\r\t\u{1b}\u{202e}\u{200b}\"\\";
        let escaped = r#"a\n\r\t\u{1b}\u{202e}\u{200b}\"\\"#;
        for (action, expected) in [
            (
                Action::Type { text: text.into() },
                format!("Type \"{escaped}\""),
            ),
            (press(text), format!("Press \"{escaped}\"")),
            (
                Action::Done { text: text.into() },
                format!("Done: \"{escaped}\""),
            ),
        ] {
            assert_eq!(action.label(), expected);
            assert!(action
                .label()
                .chars()
                .all(|c| c.is_ascii() && !c.is_control()));
        }
    }

    #[test]
    fn scroll_labels_show_direction_without_overflow() {
        assert_eq!(Action::Scroll { lines: 2 }.label(), "Scroll down 2 lines");
        assert_eq!(Action::Scroll { lines: -2 }.label(), "Scroll up 2 lines");
        assert_eq!(
            Action::Scroll { lines: i32::MIN }.label(),
            "Scroll up 2147483648 lines"
        );
    }

    #[test]
    fn approval_consumes_the_exact_pending_action_once() {
        let mut session = session();
        let action = press("enter");
        session.propose(action.clone()).unwrap();
        assert_eq!(session.pending(), Some(&action));
        assert!(session.propose(press("tab")).is_err());
        assert_eq!(session.approve().unwrap(), action);
        assert!(session.pending().is_none());
        assert!(session.approve().is_err());
        assert!(session.history().is_empty());
    }

    #[test]
    fn invalid_proposals_do_not_replace_pending_actions() {
        let mut session = session();
        session.propose(press("enter")).unwrap();
        assert!(session.propose(press("unsupported")).is_err());
        assert_eq!(session.approve().unwrap(), press("enter"));
    }

    #[test]
    fn expired_approvals_are_hidden_and_consumed() {
        let mut session = session();
        session.propose(press("enter")).unwrap();
        session.pending.as_mut().unwrap().proposed_at = Instant::now() - APPROVAL_TIMEOUT;
        assert!(session.pending().is_none());
        assert!(session.approve().unwrap_err().contains("expired"));
        assert!(session.approve().is_err());
        assert_eq!(session.steps, 0);
        session.propose(press("tab")).unwrap();
        assert_eq!(session.approve().unwrap(), press("tab"));
    }

    #[test]
    fn a_new_proposal_can_replace_an_expired_one() {
        let mut session = session();
        session.propose(press("enter")).unwrap();
        session.pending.as_mut().unwrap().proposed_at = Instant::now() - APPROVAL_TIMEOUT;
        session.propose(press("tab")).unwrap();
        assert_eq!(session.approve().unwrap(), press("tab"));
    }

    #[test]
    fn repeated_approvals_are_limited_even_without_success_records() {
        let mut session = session();
        for _ in 0..MAX_REPEATS {
            session.propose(press("enter")).unwrap();
            session.approve().unwrap();
        }
        assert!(session.propose(press("enter")).is_err());
        session.propose(press("tab")).unwrap();
        session.approve().unwrap();
        session.propose(press("enter")).unwrap();
        assert_eq!(session.approve().unwrap(), press("enter"));
    }

    #[test]
    fn step_limit_applies_across_different_actions() {
        let mut session = session();
        for i in 0..MAX_STEPS {
            session
                .propose(press(if i % 2 == 0 { "enter" } else { "tab" }))
                .unwrap();
            session.approve().unwrap();
        }
        assert!(session.propose(press("escape")).is_err());
        assert!(session.approve().is_err());
    }

    #[test]
    fn stop_discards_pending_and_prevents_further_actions() {
        let mut session = session();
        session.propose(press("enter")).unwrap();
        session.stop();
        session.stop();
        assert!(session.pending().is_none());
        assert!(session.approve().is_err());
        assert!(session.propose(press("tab")).is_err());
    }

    #[test]
    fn history_records_success_with_safe_labels_and_dry_run_marker() {
        let mut live = session();
        let action = Action::Type {
            text: "a\nb".into(),
        };
        live.record_success(&action);
        assert_eq!(live.task(), "Test task");
        assert_eq!(live.history(), &[r#"Type "a\nb""#.to_string()]);

        let mut dry = Session::new("Preview".into(), true);
        dry.record_success(&action);
        assert_eq!(dry.history(), &[r#"Dry run: Type "a\nb""#.to_string()]);
    }

    #[test]
    fn done_remains_for_the_caller_to_handle() {
        let mut session = session();
        let action = Action::Done {
            text: "Finished".into(),
        };
        session.propose(action.clone()).unwrap();
        assert_eq!(session.approve().unwrap(), action);
        session.propose(press("tab")).unwrap();
        assert_eq!(session.approve().unwrap(), press("tab"));
    }
}
