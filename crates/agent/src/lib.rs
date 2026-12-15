use serde::{Deserialize, Serialize};

pub const MAX_STEPS: usize = 50;
pub const MAX_REPEATS: usize = 3;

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
            Self::Type { text } => {
                if text.is_empty() || text.chars().count() > 120 {
                    return Err("Type text must contain between 1 and 120 characters.".into());
                }
                if text.chars().any(hidden) {
                    return Err(
                        "Type text must not contain controls or invisible characters.".into(),
                    );
                }
            }
            Self::Scroll { lines } => {
                if *lines == 0 || lines.unsigned_abs() > 10 {
                    return Err("Scroll must be between 1 and 10 lines in either direction.".into());
                }
            }
            Self::Done { text } => {
                if text.chars().count() > 500 {
                    return Err("Done text must not exceed 500 characters.".into());
                }
                if text.chars().any(hidden) {
                    return Err(
                        "Done text must not contain controls or invisible characters.".into(),
                    );
                }
            }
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
    let mut result = String::new();
    for c in text.chars() {
        if hidden(c) || matches!(c, '"' | '\\') {
            result.extend(c.escape_default());
        } else {
            result.push(c);
        }
    }
    result
}

fn hidden(c: char) -> bool {
    c.is_control()
        || (c.is_whitespace() && c != ' ')
        || matches!(
            c,
            '\u{ad}'
                | '\u{34f}'
                | '\u{600}'..='\u{605}'
                | '\u{61c}'
                | '\u{6dd}'
                | '\u{70f}'
                | '\u{890}'..='\u{891}'
                | '\u{8e2}'
                | '\u{115f}'..='\u{1160}'
                | '\u{17b4}'..='\u{17b5}'
                | '\u{180b}'..='\u{180f}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{2800}'
                | '\u{3164}'
                | '\u{fe00}'..='\u{fe0f}'
                | '\u{feff}'
                | '\u{ffa0}'
                | '\u{fff0}'..='\u{fffb}'
                | '\u{110bd}'
                | '\u{110cd}'
                | '\u{13430}'..='\u{13455}'
                | '\u{1bca0}'..='\u{1bca3}'
                | '\u{1d173}'..='\u{1d17a}'
                | '\u{e0000}'..='\u{e0fff}'
        )
}

pub struct Session {
    task: String,
    history: Vec<String>,
    steps: usize,
    last_attempt: Option<Action>,
    repeats: usize,
    stopped: bool,
}

impl Session {
    pub fn new(task: String) -> Self {
        Self {
            task,
            history: Vec::new(),
            steps: 0,
            last_attempt: None,
            repeats: 0,
            stopped: false,
        }
    }

    pub fn begin_step(&mut self, action: &Action) -> Result<(), String> {
        if self.stopped {
            return Err("Session is stopped.".into());
        }
        action.validate()?;
        if self.steps >= MAX_STEPS {
            return Err(format!("Session reached the limit of {MAX_STEPS} steps."));
        }
        if self.last_attempt.as_ref() == Some(action) && self.repeats >= MAX_REPEATS {
            return Err(format!(
                "The same action cannot repeat more than {MAX_REPEATS} times."
            ));
        }
        if self.last_attempt.as_ref() == Some(action) {
            self.repeats += 1;
        } else {
            self.repeats = 1;
        }
        self.steps += 1;
        self.last_attempt = Some(action.clone());
        Ok(())
    }

    pub fn history(&self) -> &[String] {
        &self.history
    }

    pub fn task(&self) -> &str {
        &self.task
    }

    pub fn record_success(&mut self, action: &Action) {
        self.history.push(action.label());
    }

    pub fn stop(&mut self) {
        self.stopped = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> Session {
        Session::new("Test task".into())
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
    fn type_limits_count_unicode_characters_not_bytes() {
        for text in ["".to_string(), "a".repeat(121), "界".repeat(121)] {
            assert!(Action::Type { text }.validate().is_err());
        }
        for text in ["a".to_string(), "界".repeat(120)] {
            assert!(Action::Type { text }.validate().is_ok());
        }
    }

    #[test]
    fn done_text_is_limited_to_500_unicode_characters() {
        for text in [String::new(), "界".repeat(500)] {
            assert!(Action::Done { text }.validate().is_ok());
        }
        for text in ["a".repeat(501), "界".repeat(501)] {
            assert!(Action::Done { text }.validate().is_err());
        }
    }

    #[test]
    fn text_rejects_controls_invisible_characters_and_direction_controls() {
        let forbidden = [
            '\0',
            '\n',
            '\r',
            '\t',
            '\u{1b}',
            '\u{7f}',
            '\u{85}',
            '\u{a0}',
            '\u{ad}',
            '\u{34f}',
            '\u{61c}',
            '\u{115f}',
            '\u{180e}',
            '\u{200b}',
            '\u{200c}',
            '\u{200d}',
            '\u{200e}',
            '\u{200f}',
            '\u{2028}',
            '\u{2029}',
            '\u{202a}',
            '\u{202b}',
            '\u{202c}',
            '\u{202d}',
            '\u{202e}',
            '\u{2060}',
            '\u{2066}',
            '\u{2067}',
            '\u{2068}',
            '\u{2069}',
            '\u{2800}',
            '\u{3164}',
            '\u{fe0f}',
            '\u{feff}',
            '\u{ffa0}',
            '\u{1bca0}',
            '\u{e0001}',
            '\u{e0100}',
        ];
        for c in forbidden {
            let text = format!("before{c}after");
            assert!(
                Action::Type { text: text.clone() }.validate().is_err(),
                "{c:?}"
            );
            assert!(
                Action::Done { text: text.clone() }.validate().is_err(),
                "{c:?}"
            );
            let mut session = session();
            assert!(session.begin_step(&Action::Type { text }).is_err(), "{c:?}");
            assert_eq!(session.steps, 0);
        }
    }

    #[test]
    fn ordinary_unicode_is_valid_and_readable_in_labels() {
        let text = "Café Ελληνικά Привет مرحبا 世界 😀 e\u{301}";
        let action = Action::Type { text: text.into() };
        assert!(action.validate().is_ok());
        assert_eq!(action.label(), format!("Type \"{text}\""));
        let action = Action::Done { text: text.into() };
        assert!(action.validate().is_ok());
        assert_eq!(action.label(), format!("Done: \"{text}\""));
    }

    #[test]
    fn scroll_validation_rejects_zero_and_excessive_magnitudes() {
        for lines in [i32::MIN, -11, 0, 11, i32::MAX] {
            assert!(Action::Scroll { lines }.validate().is_err());
        }
        for lines in [-10, -1, 1, 10] {
            assert!(Action::Scroll { lines }.validate().is_ok());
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
    fn begin_step_counts_attempts_without_recording_success() {
        let mut session = session();
        let action = press("enter");
        session.begin_step(&action).unwrap();
        assert_eq!(session.steps, 1);
        assert_eq!(session.last_attempt, Some(action));
        session.begin_step(&press("tab")).unwrap();
        assert_eq!(session.steps, 2);
        assert!(session.history().is_empty());
    }

    #[test]
    fn invalid_actions_do_not_count_or_reset_repeats() {
        let mut session = session();
        assert!(session.begin_step(&press("unsupported")).is_err());
        assert_eq!(session.steps, 0);
        for _ in 0..MAX_REPEATS {
            session.begin_step(&press("enter")).unwrap();
        }
        assert!(session.begin_step(&press("unsupported")).is_err());
        assert_eq!(session.steps, MAX_REPEATS);
        assert!(session.begin_step(&press("enter")).is_err());
    }

    #[test]
    fn repeated_attempts_are_limited_even_without_success_records() {
        let mut session = session();
        for _ in 0..MAX_REPEATS {
            session.begin_step(&press("enter")).unwrap();
        }
        assert!(session.begin_step(&press("enter")).is_err());
        assert_eq!(session.steps, MAX_REPEATS);
        session.begin_step(&press("tab")).unwrap();
        session.begin_step(&press("enter")).unwrap();
        assert_eq!(session.repeats, 1);
    }

    #[test]
    fn step_limit_applies_across_different_actions() {
        let mut session = session();
        for i in 0..MAX_STEPS {
            session
                .begin_step(&press(if i % 2 == 0 { "enter" } else { "tab" }))
                .unwrap();
        }
        assert!(session.begin_step(&press("escape")).is_err());
        assert_eq!(session.steps, MAX_STEPS);
    }

    #[test]
    fn stop_prevents_further_actions() {
        let mut session = session();
        session.begin_step(&press("enter")).unwrap();
        session.stop();
        session.stop();
        assert!(session.begin_step(&press("tab")).is_err());
        assert_eq!(session.steps, 1);
    }

    #[test]
    fn history_records_success_with_safe_labels() {
        let mut live = session();
        let action = Action::Type {
            text: "a\nb".into(),
        };
        live.record_success(&action);
        assert_eq!(live.task(), "Test task");
        assert_eq!(live.history(), &[r#"Type "a\nb""#.to_string()]);
    }

    #[test]
    fn done_remains_for_the_caller_to_handle() {
        let mut session = session();
        let action = Action::Done {
            text: "Finished".into(),
        };
        session.begin_step(&action).unwrap();
        session.begin_step(&press("tab")).unwrap();
        assert_eq!(session.steps, 2);
    }
}
