use crate::env_context::TerminalContext;
use crate::llm::{self, AskReply, ReplySegment};
use crate::settings::AppSettings;
use crate::terminal_tab;
use gtk4::glib::{self, clone};
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, Label, Orientation, PolicyType, ScrolledWindow, TextView,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc;
use std::thread;
use vte4::prelude::*;
use vte4::{Format, Terminal};

/// What the request thread reports to the panel.
enum AskEvent {
    /// The reply so far.
    Partial(String),
    Done(Result<(AskReply, String), String>),
}

/// Earlier turns kept for follow-ups; older ones are dropped.
const MAX_TURNS: usize = 8;
/// How much of a question the conversation shows (an Explain is long).
const QUESTION_PREVIEW_CHARS: usize = 160;

/// Side panel for AI Ask: prompt → reply with Apply/Run only on shell code blocks.
pub struct AskPanel {
    root: GtkBox,
    results: GtkBox,
    results_scroll: ScrolledWindow,
    /// Where the reply being received goes.
    reply_box: RefCell<Option<GtkBox>>,
    /// The conversation so far, sent with each follow-up.
    history: RefCell<Vec<llm::Turn>>,
    status: Label,
    prompt: TextView,
    ask_btn: Button,
    explain_btn: Button,
    visible: RefCell<bool>,
    busy: RefCell<bool>,
}

impl AskPanel {
    pub fn build() -> Rc<Self> {
        let root = GtkBox::new(Orientation::Vertical, 10);
        root.add_css_class("ask-panel");
        root.set_size_request(300, -1);
        root.set_hexpand(false);
        root.set_vexpand(true);
        root.set_halign(Align::End);
        root.set_valign(Align::Fill);
        root.set_visible(false);

        let header = GtkBox::new(Orientation::Horizontal, 8);
        let title = Label::new(Some("Ask"));
        title.add_css_class("ask-title");
        title.set_hexpand(true);
        title.set_xalign(0.0);
        let new_chat = Button::from_icon_name("list-add-symbolic");
        new_chat.add_css_class("ask-close");
        new_chat.set_tooltip_text(Some("New chat"));
        let close = Button::from_icon_name("window-close-symbolic");
        close.add_css_class("ask-close");
        close.set_tooltip_text(Some("Close"));
        header.append(&title);
        header.append(&new_chat);
        header.append(&close);
        root.append(&header);

        let status = Label::new(None);
        status.add_css_class("ask-status");
        status.set_wrap(true);
        status.set_xalign(0.0);
        root.append(&status);

        let results = GtkBox::new(Orientation::Vertical, 10);
        results.add_css_class("ask-results");
        results.set_hexpand(true);

        let results_scroll = ScrolledWindow::new();
        results_scroll.set_policy(PolicyType::Never, PolicyType::Automatic);
        results_scroll.set_vexpand(true);
        results_scroll.set_child(Some(&results));
        root.append(&results_scroll);

        let prompt = TextView::new();
        prompt.add_css_class("ask-prompt");
        prompt.set_wrap_mode(gtk4::WrapMode::WordChar);
        prompt.set_accepts_tab(false);
        prompt.set_monospace(true);
        prompt.set_size_request(-1, 64);

        let prompt_scroll = ScrolledWindow::new();
        prompt_scroll.set_policy(PolicyType::Automatic, PolicyType::Automatic);
        prompt_scroll.set_child(Some(&prompt));
        prompt_scroll.set_min_content_height(64);
        prompt_scroll.set_max_content_height(160);
        prompt_scroll.add_css_class("ask-prompt-scroll");
        root.append(&prompt_scroll);

        let explain_btn = Button::with_label("Explain last command");
        explain_btn.add_css_class("ask-explain");
        explain_btn.set_tooltip_text(Some(
            "Send the last command and its output, or the selected text (Ctrl+Shift+E)",
        ));
        let ask_btn = Button::with_label("Ask");
        ask_btn.add_css_class("ask-submit");
        let actions = GtkBox::new(Orientation::Horizontal, 6);
        actions.set_halign(Align::End);
        actions.append(&explain_btn);
        actions.append(&ask_btn);
        root.append(&actions);

        let panel = Rc::new(Self {
            root,
            results,
            results_scroll,
            reply_box: RefCell::new(None),
            history: RefCell::new(Vec::new()),
            status,
            prompt,
            ask_btn,
            explain_btn,
            visible: RefCell::new(false),
            busy: RefCell::new(false),
        });

        close.connect_clicked(clone!(
            #[strong]
            panel,
            move |_| {
                panel.set_visible(false);
            }
        ));
        new_chat.connect_clicked(clone!(
            #[weak]
            panel,
            move |_| {
                if !*panel.busy.borrow() {
                    panel.new_chat();
                    panel.set_status("");
                    panel.prompt.grab_focus();
                }
            }
        ));

        // Enter sends; Shift+Enter starts a new line.
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        keys.connect_key_pressed(clone!(
            #[weak]
            panel,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, mods| {
                use gtk4::gdk::{Key, ModifierType};
                let enter = matches!(key, Key::Return | Key::KP_Enter);
                if enter && !mods.contains(ModifierType::SHIFT_MASK) {
                    panel.ask_btn.emit_clicked();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            }
        ));
        panel.prompt.add_controller(keys);

        panel
    }

    pub fn widget(&self) -> &GtkBox {
        &self.root
    }

    pub fn explain_button(&self) -> &Button {
        &self.explain_btn
    }

    pub fn is_visible(&self) -> bool {
        *self.visible.borrow()
    }

    pub fn set_visible(&self, visible: bool) {
        *self.visible.borrow_mut() = visible;
        self.root.set_visible(visible);
        if visible {
            self.prompt.grab_focus();
        }
    }

    pub fn toggle(&self) {
        self.set_visible(!self.is_visible());
    }

    /// The conversation so far, oldest first.
    pub fn history(&self) -> Vec<llm::Turn> {
        self.history.borrow().clone()
    }

    /// Show a conversation saved by the last session, ready for follow-ups.
    pub fn restore(
        &self,
        turns: Vec<llm::Turn>,
        get_terminal: impl Fn() -> Option<Terminal> + 'static,
    ) {
        self.new_chat();
        let get_terminal = Rc::new(get_terminal);
        for turn in &turns {
            self.begin_turn(&turn.question);
            match llm::parse_reply(&turn.answer) {
                Ok(reply) => {
                    let get_terminal = get_terminal.clone();
                    self.show_reply(reply, move || get_terminal());
                }
                Err(_) => {
                    let label = Label::new(Some(turn.answer.trim()));
                    label.set_wrap(true);
                    label.set_xalign(0.0);
                    label.set_selectable(true);
                    label.add_css_class("ask-text");
                    self.reply_box().append(&label);
                }
            }
        }
        let extra = turns.len().saturating_sub(MAX_TURNS);
        *self.history.borrow_mut() = turns[extra..].to_vec();
        self.update_placeholder();
        self.set_status("Earlier conversation. Ask a follow-up, or + for a new chat.");
    }

    /// Forget the conversation and clear it from the panel.
    pub fn new_chat(&self) {
        self.history.borrow_mut().clear();
        self.reply_box.borrow_mut().take();
        while let Some(child) = self.results.first_child() {
            self.results.remove(&child);
        }
        self.prompt.buffer().set_text("");
        self.update_placeholder();
    }

    fn update_placeholder(&self) {
        let follow_up = !self.history.borrow().is_empty();
        self.prompt.set_tooltip_text(Some(if follow_up {
            "Ask a follow-up (Enter to send, Shift+Enter for a new line)"
        } else {
            "Ask anything (Enter to send, Shift+Enter for a new line)"
        }));
    }

    /// Start a turn in the conversation: show the question, and make room
    /// for its reply.
    fn begin_turn(&self, question: &str) {
        let turn = GtkBox::new(Orientation::Vertical, 6);
        turn.add_css_class("ask-turn");
        let shown = question_preview(question);
        let label = Label::new(Some(&shown));
        label.set_wrap(true);
        label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
        label.set_xalign(0.0);
        label.set_selectable(true);
        label.add_css_class("ask-question");
        turn.append(&label);
        let reply = GtkBox::new(Orientation::Vertical, 8);
        turn.append(&reply);
        self.results.append(&turn);
        *self.reply_box.borrow_mut() = Some(reply);
        self.scroll_to_end();
    }

    /// Show the newest part of the conversation (once it has been laid out).
    fn scroll_to_end(&self) {
        let adjustment = self.results_scroll.vadjustment();
        glib::idle_add_local_once(move || {
            adjustment.set_value(adjustment.upper() - adjustment.page_size());
        });
    }

    fn reply_box(&self) -> GtkBox {
        self.reply_box
            .borrow_mut()
            .get_or_insert_with(|| {
                let reply = GtkBox::new(Orientation::Vertical, 8);
                self.results.append(&reply);
                reply
            })
            .clone()
    }

    fn clear_reply(&self) {
        let reply = self.reply_box();
        while let Some(child) = reply.first_child() {
            reply.remove(&child);
        }
    }

    pub fn set_status(&self, text: &str) {
        self.status.remove_css_class("ask-status-sharing");
        self.status.set_text(text);
    }

    /// Show the panel with a message, for when there is nothing to ask.
    pub fn notify(&self, text: &str) {
        self.set_visible(true);
        self.set_status(text);
    }

    pub fn set_status_sharing(&self, text: &str) {
        self.status.add_css_class("ask-status-sharing");
        self.status.set_text(text);
    }

    pub fn prompt_text(&self) -> String {
        let buffer = self.prompt.buffer();
        let (start, end) = buffer.bounds();
        buffer.text(&start, &end, false).to_string()
    }

    /// Show the reply as it streams in, as plain text; `show_reply` replaces
    /// it with the formatted reply (and its Apply/Run buttons) at the end.
    fn show_partial(&self, text: &str) {
        let reply = self.reply_box();
        let label = match reply.first_child().and_downcast::<Label>() {
            Some(label) if label.has_css_class("ask-streaming") => label,
            _ => {
                self.clear_reply();
                let label = Label::new(None);
                label.set_wrap(true);
                label.set_xalign(0.0);
                label.set_selectable(true);
                label.add_css_class("ask-text");
                label.add_css_class("ask-streaming");
                reply.append(&label);
                label
            }
        };
        label.set_text(text.trim());
        self.scroll_to_end();
        self.set_status("Answering…");
    }

    pub fn show_reply(
        &self,
        reply: AskReply,
        get_terminal: impl Fn() -> Option<Terminal> + 'static,
    ) {
        self.clear_reply();
        let results = self.reply_box();
        if reply.is_empty() {
            self.set_status("Empty reply.");
            return;
        }

        let runnable = reply.runnable_count();
        if runnable == 0 {
            self.set_status("No runnable code blocks — Apply/Run only appears on shell fences.");
        } else {
            self.set_status(&format!("{runnable} runnable block(s)"));
        }

        let get_terminal = Rc::new(get_terminal);
        for segment in reply.segments {
            match segment {
                ReplySegment::Text(text) => {
                    let text = text.trim();
                    if text.is_empty() {
                        continue;
                    }
                    let label = Label::new(Some(text));
                    label.set_wrap(true);
                    label.set_xalign(0.0);
                    label.set_selectable(true);
                    label.add_css_class("ask-text");
                    results.append(&label);
                }
                ReplySegment::Code { code, .. } => {
                    let row = GtkBox::new(Orientation::Vertical, 6);
                    row.add_css_class("ask-command-row");

                    let label = Label::new(Some(&code));
                    label.set_wrap(true);
                    label.set_xalign(0.0);
                    label.set_selectable(true);
                    label.add_css_class("ask-command-text");

                    let buttons = GtkBox::new(Orientation::Horizontal, 6);
                    buttons.set_halign(Align::End);

                    let apply = Button::with_label("Apply");
                    apply.add_css_class("ask-apply");
                    apply.set_tooltip_text(Some("Paste into the terminal (no Enter)"));

                    let run = Button::with_label("Run");
                    run.add_css_class("ask-apply");
                    run.add_css_class("ask-run");
                    run.set_tooltip_text(Some("Paste and send Enter"));

                    let code_apply = code.clone();
                    let get_term = get_terminal.clone();
                    apply.connect_clicked(move |_| {
                        if let Some(term) = get_term() {
                            terminal_tab::feed_text(&term, &code_apply);
                            term.grab_focus();
                        }
                    });

                    let code_run = code;
                    let get_term = get_terminal.clone();
                    run.connect_clicked(move |_| {
                        if let Some(term) = get_term() {
                            let mut payload = code_run.clone();
                            if !payload.ends_with('\n') {
                                payload.push('\n');
                            }
                            terminal_tab::feed_text(&term, &payload);
                            term.grab_focus();
                        }
                    });

                    buttons.append(&apply);
                    buttons.append(&run);
                    row.append(&label);
                    row.append(&buttons);
                    results.append(&row);
                }
            }
        }
    }

    /// Run an Ask query (from the panel button or an in-shell prefix).
    /// With `fresh`, the question starts a new conversation; otherwise it
    /// follows up on the one shown.
    pub fn run_prompt(
        panel: &Rc<Self>,
        prompt: &str,
        fresh: bool,
        settings: &AppSettings,
        get_terminal: impl Fn() -> Option<Terminal> + 'static,
        open_settings: impl Fn() + 'static,
    ) {
        let prompt = prompt.trim();
        if prompt.is_empty() {
            panel.set_status("Enter a prompt first.");
            return;
        }
        if !settings.llm_configured() {
            panel.set_status("Configure endpoint and API key in Settings.");
            open_settings();
            return;
        }
        if *panel.busy.borrow() {
            panel.set_status("Already waiting on a reply…");
            return;
        }

        if fresh {
            panel.new_chat();
        }
        panel.prompt.buffer().set_text("");
        panel.set_visible(true);
        panel.begin_turn(prompt);
        if settings.ask_share_terminal_context {
            panel.set_status_sharing("Sharing terminal context…");
        } else {
            panel.set_status("Thinking… (terminal context not shared)");
        }
        panel.ask_btn.set_sensitive(false);
        panel.explain_btn.set_sensitive(false);
        *panel.busy.borrow_mut() = true;

        let context = if settings.ask_share_terminal_context {
            get_terminal()
                .map(|term| TerminalContext::from_terminal(&term))
                .unwrap_or_default()
        } else {
            TerminalContext::default()
        };

        let (tx, rx) = mpsc::channel::<AskEvent>();
        let settings_c = settings.clone();
        let prompt_owned = prompt.to_string();
        let history = panel.history.borrow().clone();
        thread::spawn(move || {
            let partial = tx.clone();
            let result =
                llm::chat_streaming(&settings_c, &history, &prompt_owned, &context, |so_far| {
                    let _ = partial.send(AskEvent::Partial(so_far.to_string()));
                });
            let _ = tx.send(AskEvent::Done(result));
        });

        let get_terminal = Rc::new(get_terminal);
        glib::timeout_add_local(
            std::time::Duration::from_millis(50),
            clone!(
                #[strong]
                panel,
                #[strong]
                get_terminal,
                #[to_owned]
                prompt,
                move || {
                    // Only the newest partial reply matters.
                    let mut latest = None;
                    let event = loop {
                        match rx.try_recv() {
                            Ok(AskEvent::Partial(text)) => latest = Some(text),
                            Ok(AskEvent::Done(result)) => break Ok(result),
                            Err(err) => break Err(err),
                        }
                    };
                    if let (Some(text), Err(mpsc::TryRecvError::Empty)) = (&latest, &event) {
                        panel.show_partial(text);
                    }
                    match event {
                        Ok(Ok((reply, raw))) => {
                            {
                                let mut history = panel.history.borrow_mut();
                                history.push(llm::Turn {
                                    question: prompt.clone(),
                                    answer: raw,
                                });
                                let extra = history.len().saturating_sub(MAX_TURNS);
                                history.drain(..extra);
                            }
                            panel.update_placeholder();
                            *panel.busy.borrow_mut() = false;
                            panel.ask_btn.set_sensitive(true);
                            panel.explain_btn.set_sensitive(true);
                            let gt = get_terminal.clone();
                            panel.show_reply(reply, move || gt());
                            glib::ControlFlow::Break
                        }
                        Ok(Err(err)) => {
                            *panel.busy.borrow_mut() = false;
                            panel.ask_btn.set_sensitive(true);
                            panel.explain_btn.set_sensitive(true);
                            panel.set_status(&err);
                            glib::ControlFlow::Break
                        }
                        Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                        Err(mpsc::TryRecvError::Disconnected) => {
                            *panel.busy.borrow_mut() = false;
                            panel.ask_btn.set_sensitive(true);
                            panel.explain_btn.set_sensitive(true);
                            panel.set_status("Request cancelled.");
                            glib::ControlFlow::Break
                        }
                    }
                }
            ),
        );
    }

    /// Wire the Ask submit button (must be called once after build).
    pub fn connect_ask(
        panel: &Rc<Self>,
        get_settings: impl Fn() -> AppSettings + 'static,
        get_terminal: impl Fn() -> Option<Terminal> + 'static,
        open_settings: impl Fn() + 'static,
    ) {
        let get_terminal = Rc::new(get_terminal);
        let open_settings = Rc::new(open_settings);

        panel.ask_btn.connect_clicked(clone!(
            #[strong]
            panel,
            #[strong]
            get_terminal,
            #[strong]
            open_settings,
            move |_| {
                let settings = get_settings();
                let prompt = panel.prompt_text();
                let gt = get_terminal.clone();
                let os = open_settings.clone();
                Self::run_prompt(
                    &panel,
                    &prompt,
                    false,
                    &settings,
                    move || gt(),
                    move || os(),
                );
            }
        ));
    }
}

/// Run an Ask query inline in the terminal (no Ask side panel).
/// Caller should already have cleared the typed `?? …` line and stopped Enter.
pub fn run_shell_ask(
    terminal: &Terminal,
    question: &str,
    settings: &AppSettings,
    open_settings: impl Fn() + 'static,
) {
    let question = question.trim();
    if question.is_empty() {
        return;
    }
    if !settings.llm_configured() {
        terminal_tab::feed_output(
            terminal,
            "\r\n\x1b[33mask:\x1b[0m set endpoint + API key in Settings first.\r\n",
        );
        // Redraw shell prompt.
        terminal_tab::feed_text(terminal, "\n");
        open_settings();
        return;
    }

    let share = settings.ask_share_terminal_context;
    let context = if share {
        TerminalContext::from_terminal(terminal)
    } else {
        TerminalContext::default()
    };
    let share_note = if share {
        "\x1b[33m[sharing terminal context]\x1b[0m"
    } else {
        "\x1b[2m[terminal context not shared]\x1b[0m"
    };
    terminal_tab::feed_output(
        terminal,
        &format!("\r\n\x1b[1;36m??\x1b[0m {question}\r\n{share_note}\r\n\x1b[2m…\x1b[0m\r\n"),
    );

    let (tx, rx) = mpsc::channel::<Result<AskReply, String>>();
    let settings_c = settings.clone();
    let question_owned = question.to_string();
    thread::spawn(move || {
        let _ = tx.send(llm::ask(&settings_c, &question_owned, &context));
    });

    let term = terminal.clone();
    glib::timeout_add_local(std::time::Duration::from_millis(50), move || {
        match rx.try_recv() {
            Ok(Ok(reply)) => {
                terminal_tab::feed_output(&term, &format_reply_for_terminal(&reply));
                // Empty Enter so the shell reprints a clean prompt under the answer.
                terminal_tab::feed_text(&term, "\n");
                glib::ControlFlow::Break
            }
            Ok(Err(err)) => {
                terminal_tab::feed_output(&term, &format!("\x1b[31mask error:\x1b[0m {err}\r\n"));
                terminal_tab::feed_text(&term, "\n");
                glib::ControlFlow::Break
            }
            Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(mpsc::TryRecvError::Disconnected) => {
                terminal_tab::feed_output(&term, "\x1b[31mask:\x1b[0m request cancelled.\r\n");
                terminal_tab::feed_text(&term, "\n");
                glib::ControlFlow::Break
            }
        }
    });
}

fn format_reply_for_terminal(reply: &AskReply) -> String {
    let mut out = String::new();
    if reply.is_empty() {
        out.push_str("\x1b[2m(empty reply)\x1b[0m\r\n");
        return out;
    }

    for segment in &reply.segments {
        match segment {
            ReplySegment::Text(text) => {
                let text = text.trim();
                if text.is_empty() {
                    continue;
                }
                for line in text.lines() {
                    out.push_str(line);
                    out.push_str("\r\n");
                }
            }
            ReplySegment::Code { code, .. } => {
                out.push_str("\x1b[32m");
                for line in code.lines() {
                    out.push_str("  ");
                    out.push_str(line);
                    out.push_str("\r\n");
                }
                out.push_str("\x1b[0m");
            }
        }
    }
    out
}

/// Build Ask toolbar button for the top bar.
pub fn build_ask_button() -> Button {
    let btn = Button::with_label("Ask");
    btn.add_css_class("ask-btn");
    btn.set_tooltip_text(Some("Ask AI for commands"));
    btn.set_focus_on_click(false);
    btn
}

/// Read the current input line from a VTE (prompt + typed text up to the cursor).
pub fn current_input_line(terminal: &Terminal) -> Option<String> {
    let (col, row) = terminal.cursor_position();
    let (text, _) = terminal.text_range_format(Format::Text, row, 0, row, col.max(0));
    text.map(|t| t.to_string()).filter(|t| !t.trim().is_empty())
}

/// If `line` is an Ask request using `prefix`, return the question text.
///
/// Works with classic prompts (`$`, `%`) and fancy ones (`➜`, `❯`, oh-my-zsh), by
/// locating the ask prefix as its own token (start-of-line or after whitespace).
///
/// Example: `➜  proj git:(main) ✗ ?? list large files` → `list large files`.
pub fn extract_shell_ask_query(line: &str, prefix: &str) -> Option<String> {
    let prefix = prefix.trim();
    if prefix.is_empty() {
        return None;
    }
    let line = line.trim_end_matches(['\r', '\n']);

    // Prefer last prefix token so prompts that contain the same characters earlier
    // (unlikely) don't steal the match.
    let mut found_at: Option<usize> = None;
    let mut from = 0usize;
    while from <= line.len() {
        let Some(rel) = line[from..].find(prefix) else {
            break;
        };
        let abs = from + rel;
        let before_ok = if abs == 0 {
            true
        } else {
            line[..abs]
                .chars()
                .next_back()
                .map(|c| c.is_whitespace())
                .unwrap_or(false)
        };
        if before_ok {
            found_at = Some(abs);
        }
        from = abs + prefix.len().max(1);
    }

    let start = found_at?;
    let rest = line[start + prefix.len()..].trim();
    if rest.is_empty() {
        None
    } else {
        Some(rest.to_string())
    }
}

/// Clear the current readline-style input (Ctrl+U) so the Ask line never runs in the shell.
pub fn clear_shell_input_line(terminal: &Terminal) {
    // ASCII NAK — kill-to-start-of-line in emacs/readline (bash/zsh/fish defaults).
    terminal_tab::feed_text(terminal, "\u{15}");
}

/// The first part of a question, for showing in the conversation.
fn question_preview(question: &str) -> String {
    let question = question.trim();
    if question.chars().count() <= QUESTION_PREVIEW_CHARS {
        return question.to_string();
    }
    let cut: String = question.chars().take(QUESTION_PREVIEW_CHARS).collect();
    format!("{}…", cut.trim_end())
}

/// The question sent for Explain: what to explain, and the text itself.
pub fn explain_prompt(command: Option<&str>, output: &str) -> String {
    match command {
        Some(command) => {
            let output = if output.trim().is_empty() {
                "(no output)"
            } else {
                output
            };
            format!(
                "Explain what happened when I ran this command in my terminal. If it failed, \
                 say why and how to fix it. The first line is my shell prompt followed by the \
                 command.\n\nCommand:\n```\n{command}\n```\n\nOutput:\n```\n{output}\n```"
            )
        }
        None => format!(
            "Explain this text from my terminal. If it shows an error, say why and how to \
             fix it.\n\n```\n{output}\n```"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_after_bash_prompt() {
        let q = extract_shell_ask_query("md@host:~/proj$ ?? list files", "??").unwrap();
        assert_eq!(q, "list files");
    }

    #[test]
    fn extracts_after_oh_my_zsh_prompt() {
        let q = extract_shell_ask_query(
            "➜  el-terminal git:(main) ✗ ?? how do I find large files",
            "??",
        )
        .unwrap();
        assert_eq!(q, "how do I find large files");
    }

    #[test]
    fn extracts_hash_prefix() {
        let q = extract_shell_ask_query("host% #? show disks", "#?").unwrap();
        assert_eq!(q, "show disks");
    }

    #[test]
    fn ignores_non_prefix_commands() {
        assert!(extract_shell_ask_query("md@host:~$ ls -la", "??").is_none());
    }

    #[test]
    fn ignores_empty_question() {
        assert!(extract_shell_ask_query("md@host:~$ ??   ", "??").is_none());
    }

    #[test]
    fn ignores_glob_inside_other_text() {
        // `??` must be its own token, not mid-word.
        assert!(extract_shell_ask_query("echo foo??bar", "??").is_none());
    }
}
