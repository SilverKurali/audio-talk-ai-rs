//! Local desktop requests travel directly from the coordinator to the GTK
//! thread. They never pass through the clipboard preview or the history sink.
use std::sync::Mutex;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Task {
    Pack,
    StartReport,
    Answer { literal: bool },
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Target {
    revision: u64,
    capture: bool,
}

impl Target {
    pub fn in_form(self) -> bool {
        self.capture
    }
}

#[derive(Clone, Debug)]
pub struct Request {
    pub task: Task,
    pub text: String,
    pub target: Target,
}

#[derive(Default)]
struct Routing {
    current: Target,
    recording: Target,
    question: CancellationToken,
}

pub struct Desk {
    routing: Mutex<Routing>,
    sender: broadcast::Sender<Request>,
}

impl Default for Desk {
    fn default() -> Self {
        Self {
            routing: Mutex::default(),
            sender: broadcast::channel(16).0,
        }
    }
}

impl Desk {
    pub fn target(&self) -> Target {
        self.routing.lock().unwrap().current
    }

    /// Bind a recording to the open question atomically. A regular dictation
    /// must never be canceled by a later change to a report window.
    pub(crate) fn recording_target(&self) -> (Target, CancellationToken) {
        let mut routing = self.routing.lock().unwrap();
        routing.recording = routing.current;
        let session = if routing.current.capture {
            routing.question.child_token()
        } else {
            CancellationToken::new()
        };
        (routing.recording, session)
    }

    // Late partials stay private even after a pause or a switch to another
    // field. Only a new microphone session can release the privacy guard.
    pub fn private_preview(&self) -> bool {
        let routing = self.routing.lock().unwrap();
        routing.recording.in_form() || routing.current.in_form()
    }

    pub fn receives_preview(&self, target: Target) -> bool {
        let routing = self.routing.lock().unwrap();
        target.in_form() && routing.current == target && routing.recording == target
    }

    pub fn current(&self, ticket: Target) -> bool {
        self.target() == ticket
    }

    /// Issue a new ticket even when moving back to the same question.
    pub fn capture(&self) -> Target {
        let mut routing = self.routing.lock().unwrap();
        routing.question.cancel();
        routing.question = CancellationToken::new();
        let current = &mut routing.current;
        current.revision = current.revision.wrapping_add(1);
        current.capture = true;
        *current
    }

    pub fn pause(&self, token: Target) {
        let mut routing = self.routing.lock().unwrap();
        if routing.current == token && token.capture {
            routing.question.cancel();
            routing.current.capture = false;
            routing.current.revision = token.revision.wrapping_add(1);
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Request> {
        self.sender.subscribe()
    }

    pub(crate) fn deliver(&self, request: Request) -> bool {
        self.current(request.target) && self.sender.send(request).is_ok()
    }
}

pub const FIELDS: [&str; 3] = ["实际表现", "复现步骤", "预期结果"];
pub const LIMIT: usize = 32768;
pub const TOO_LONG: &str = "这一项太长，请缩短到 32768 字以内。";

#[derive(Default, Debug, Eq, PartialEq)]
pub struct Report {
    answers: [String; 3],
    step: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Effect {
    Changed,
    Cancel,
}

impl Report {
    pub fn step(&self) -> usize {
        self.step
    }
    pub fn reviewing(&self) -> bool {
        self.step == FIELDS.len()
    }
    pub fn current(&self) -> &str {
        self.answers
            .get(self.step)
            .map(String::as_str)
            .unwrap_or_default()
    }
    pub fn go_to(&mut self, index: usize) {
        self.step = index.min(FIELDS.len());
    }
    pub fn edit(&mut self, text: &str) -> Result<(), &'static str> {
        if text.chars().count() > LIMIT {
            return Err(TOO_LONG);
        }
        let entry = self
            .answers
            .get_mut(self.step)
            .ok_or("先选择要修改的项目。")?;
        *entry = text.to_owned();
        Ok(())
    }

    pub fn answer(&mut self, raw: &str, literal: bool) -> Result<Effect, &'static str> {
        let text = raw.trim();
        if text.is_empty() {
            return Err("没有听清，仍在这一项。");
        }
        if !literal && text.chars().count() <= 24 {
            // Spaces and soft pauses may split a command, but a line break
            // or an internal dot (as in 取消.填表) belongs to the answer.
            let command: String = text
                .trim_end_matches(|c: char| c.is_whitespace() || "，,、。.!！".contains(c))
                .chars()
                .filter(|c| !" 　，,、".contains(*c))
                .collect();
            match command.as_str() {
                "取消填表" => {
                    *self = Self::default();
                    return Ok(Effect::Cancel);
                }
                "上一项" | "上一步" | "重说上一项" | "重说" => {
                    self.step = self.step.saturating_sub(1);
                    return Ok(Effect::Changed);
                }
                "跳过" | "跳过这一项" if !self.reviewing() => {
                    // Like the Next button, leave a revisited answer intact.
                    self.step += 1;
                    return Ok(Effect::Changed);
                }
                _ => {}
            }
        }
        self.edit(raw)?;
        self.step += 1;
        Ok(Effect::Changed)
    }

    pub fn answers(&self) -> &[String; 3] {
        &self.answers
    }

    pub fn preview(&self) -> impl Iterator<Item = &str> {
        // Indentation and trailing spaces can carry meaning in Markdown.
        self.answers.iter().map(|a| {
            if a.trim().is_empty() {
                "待补充"
            } else {
                a.as_str()
            }
        })
    }

    pub fn markdown(&self) -> Option<String> {
        if self.answers.iter().all(|a| a.trim().is_empty()) {
            return None;
        }
        Some(
            FIELDS
                .iter()
                .zip(self.preview())
                .map(|(title, body)| format!("## {title}\n\n{body}"))
                .collect::<Vec<_>>()
                .join("\n\n"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{voice_clip::Draft, voice_commands::VoiceCommands};

    #[test]
    fn a_report_can_go_back_skip_correct_and_export_markdown() {
        let mut report = Report::default();
        assert_eq!(report.step(), 0);
        assert!(report.markdown().is_none());
        report.answer("点击保存，窗口闪退。", false).unwrap();
        report.answer("重说上一项。", false).unwrap();
        assert_eq!(report.step(), 0);
        assert_eq!(report.current(), "点击保存，窗口闪退。");
        report.answer("点击保存，没有响应。", false).unwrap();
        report.answer("打开设置\n点击保存", false).unwrap();
        assert_eq!(report.step(), 2);
        report.answer("跳过。", false).unwrap();
        assert!(report.reviewing());
        assert_eq!(
            report.markdown().unwrap(),
            "## 实际表现\n\n点击保存，没有响应。\n\n## 复现步骤\n\n打开设置\n点击保存\n\n## 预期结果\n\n待补充"
        );
        assert!(report.answer("不要写到系统里", false).is_err());
        report.answer("上一项", false).unwrap();
        report.answer("应该保存并返回。", false).unwrap();
        assert!(report.markdown().unwrap().ends_with("应该保存并返回。"));
        report.go_to(0);
        report.edit("手动补充").unwrap();
        report.go_to(3);
        assert!(report.markdown().unwrap().contains("手动补充"));
    }

    #[test]
    fn revisiting_and_skipping_fields_preserves_the_draft() {
        let mut report = Report::default();
        report.edit("写到一半").unwrap();
        report.answer("上一步", false).unwrap();
        assert_eq!(report.current(), "写到一半");
        report.answer("跳过", false).unwrap();
        assert_eq!(report.answers()[0], "写到一半");
        report.answer("按保存", false).unwrap();
        report.answer("上一步。", false).unwrap();
        assert_eq!(report.current(), "按保存");
        report.answer("跳过这一项。", false).unwrap();
        report.answer("跳过", false).unwrap();
        assert!(report.reviewing());
        assert_eq!(report.answers(), &["写到一半", "按保存", ""]);
        assert!(report.answer("跳过", false).is_err());
        report.go_to(1);
        assert!(report.answer(&"字".repeat(LIMIT + 1), false).is_err());
        assert_eq!(report.current(), "按保存");
        report.edit("").unwrap();
        assert_eq!(report.answers(), &["写到一半", "", ""]);
    }

    #[test]
    fn markdown_keeps_code_indentation_and_line_breaks() {
        let mut report = Report::default();
        let trace = "    panic!()\n        at src/lib.rs:2\n";
        let steps = "\tfirst\n\n\tsecond  ";
        report.edit(trace).unwrap();
        report.go_to(1);
        report.answer(steps, true).unwrap();
        report.edit(" \n\t").unwrap();
        assert_eq!(
            report.markdown().unwrap(),
            format!("## 实际表现\n\n{trace}\n\n## 复现步骤\n\n{steps}\n\n## 预期结果\n\n待补充")
        );
    }

    #[test]
    fn separate_lines_are_never_joined_to_form_a_control() {
        for text in ["取消\n填表", "上\r\n一步", "跳\u{2028}过"] {
            let mut report = Report::default();
            report.answer("原来的答案", false).unwrap();
            assert_eq!(report.answer(text, false), Ok(Effect::Changed), "{text}");
            assert_eq!(report.answers(), &["原来的答案", text, ""]);
            assert_eq!(report.step(), 2);
        }
    }

    #[test]
    fn controls_are_whole_utterances_and_cancellation_discards_only_this_draft() {
        let mut report = Report::default();
        report.answer("我点了取消填表。", false).unwrap();
        report.answer("上一项", true).unwrap();
        report.answer("跳过", true).unwrap();
        assert!(report.reviewing());
        let result = report.markdown().unwrap();
        assert!(result.contains("上一项") && result.contains("跳过"));
        assert_eq!(report.answer("取消，填表！", false), Ok(Effect::Cancel));
        assert_eq!(report, Report::default());
        assert!(report.answer("   ", false).is_err());
        assert!(report.answer(&"字".repeat(32769), false).is_err());
        assert_eq!(report.step(), 0);
    }

    #[test]
    fn local_tasks_never_become_clipboard_slots_and_accept_literal_escape() {
        for (spoken, task, text) in [
            ("提交一个 Bug。", Task::StartReport, ""),
            ("提交一 个 B U G！", Task::StartReport, ""),
            ("猫猫，打个包。", Task::Pack, ""),
            ("界面卡住了，猫猫，打个包！", Task::Pack, "界面卡住了"),
        ] {
            let draft = Draft::parse(spoken, str::to_owned);
            assert_eq!(draft.task, Some(task), "{spoken}");
            assert!(!draft.is_empty());
            assert!(!draft.requires_shell());
            assert_eq!(draft.history(), text);
        }
        for text in [
            "介绍“猫猫，打个包”。",
            "介绍「提交一个 Bug」。",
            "我想提交一个 Bug。",
            "解释猫猫打个包",
            "这句口令是，猫猫，打个包。",
            "比如说，猫猫，打个包。",
            "命令是，猫猫，打个包。",
            "文件名是，猫猫，打个包。",
            "请重复，猫猫，打个包。",
            "请复述一遍，猫猫，打个包。",
            "请介绍一下，猫猫，打个包。",
            "这个指令叫做，猫猫，打个包。",
            "猫猫.打个包",
            "提交一个.Bug",
            "提交一个.Bug。",
            "提交一个?Bug",
            "提交一个：Bug",
            "提交。一个 Bug",
            "别，猫猫，打个包。",
            "猫猫打个包以后再说。",
            "猫猫，打个包.png",
            "/tmp/提交一个Bug",
            "提交一个 Bug 的流程",
            "不要，提交一个 Bug。",
            "提交一个Bug？",
            "猫猫，打个包？",
        ] {
            let draft = Draft::parse(text, str::to_owned);
            assert!(draft.task.is_none(), "{text}");
            assert!(!draft.requires_shell(), "{text}");
            assert_eq!(draft.history(), text);
        }
        for (spoken, expected) in [
            ("原样输入，猫猫，打个包。", "猫猫，打个包。"),
            ("原样输入，提交一个 Bug。", "提交一个 Bug。"),
        ] {
            let d = Draft::parse(spoken, str::to_owned);
            assert!(d.task.is_none() && !d.requires_shell());
            assert_eq!(d.history(), expected);
        }
    }

    #[test]
    fn both_tasks_obey_custom_commands_and_existing_overrides_win() {
        let commands = VoiceCommands {
            nickname: "阿鲸".into(),
            pack: "@，收一下 | 放进书包".into(),
            form: "记录问题".into(),
            literal: "照写".into(),
            ..Default::default()
        };
        let set = commands.compile().unwrap();
        let parse = |s: &str| Draft::parse_with(s, str::to_owned, &set);
        assert_eq!(parse("打不开，阿鲸收一下。").task, Some(Task::Pack));
        assert_eq!(parse("放进书包").task, Some(Task::Pack));
        assert_eq!(parse("记录问题").task, Some(Task::StartReport));
        for old in ["猫猫打个包", "阿鲸打个包", "提交一个 Bug", "照写，记录问题"]
        {
            assert!(parse(old).task.is_none());
        }
        let old = VoiceCommands {
            hold: "猫猫打个包".into(),
            ..Default::default()
        };
        let d = Draft::parse_with("原稿，猫猫打个包", str::to_owned, &old.active());
        assert!(d.hold && d.task.is_none());
        let conflict = VoiceCommands {
            pack: old.hold.clone(),
            ..old
        };
        assert!(conflict.compile().is_err());
    }

    #[test]
    fn a_punctuated_filename_cannot_erase_a_report() {
        for filename in [
            "取消.填表",
            "取消。填表",
            "跳.过",
            "上一.项",
            "跳过.txt",
            "上一步.md",
        ] {
            let mut report = Report::default();
            report.answer("已填的答案", false).unwrap();
            assert_eq!(
                report.answer(filename, false),
                Ok(Effect::Changed),
                "{filename}"
            );
            assert_eq!(report.step(), 2);
            assert_eq!(report.answers()[1], filename);
            assert_eq!(report.answers()[0], "已填的答案");
        }
    }

    #[test]
    fn an_english_literal_marker_does_not_consume_an_identifier_or_word_prefix() {
        let commands = VoiceCommands {
            literal: "Raw".into(),
            ..Default::default()
        }
        .compile()
        .unwrap();
        for input in [
            "rawBuffer",
            "RAW_KEY",
            "raw-data",
            "raw/path",
            "raw1",
            "raw.txt",
            "raw.报告",
            "raw.rs:42",
        ] {
            assert_eq!(commands.answer(input), (input, false));
        }
        assert_eq!(commands.answer("raw, 上一项"), ("上一项", true));
        assert_eq!(commands.answer("RAW上一项"), ("上一项", true));
    }

    #[test]
    fn a_field_cannot_accept_an_answer_from_an_earlier_recording() {
        let desk = Desk::default();
        let regular = desk.target();
        let first = desk.capture();
        assert!(!desk.current(regular));
        let second = desk.capture();
        assert!(!desk.current(first));
        desk.pause(first);
        assert!(desk.current(second));
        desk.pause(second);
        assert!(!desk.current(second));
        assert!(!desk.target().in_form());
        let active = desk.capture();
        let (target, recording) = desk.recording_target();
        assert_eq!(target, active);
        assert!(!recording.is_cancelled());
        assert!(desk.receives_preview(active));
        desk.pause(active);
        assert!(recording.is_cancelled());
        assert!(!desk.receives_preview(active));
        assert!(desk.private_preview());
        let other = desk.capture();
        assert!(!desk.receives_preview(other));
        desk.pause(other);
        let (target, ordinary) = desk.recording_target();
        assert!(!target.in_form());
        assert!(!desk.private_preview());
        let question = desk.capture();
        let (_, old_answer) = desk.recording_target();
        assert!(!ordinary.is_cancelled());
        assert!(desk.capture() != question);
        assert!(old_answer.is_cancelled());
        assert!(!ordinary.is_cancelled());
    }
}
