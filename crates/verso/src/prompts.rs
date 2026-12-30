//! Questions in front of the window. Those that come with GPUI are always
//! white.

use crate::theme::{self, rgb, ui};
use gpui::{
    App, Context, EventEmitter, FocusHandle, Focusable, FontWeight, KeyDownEvent, PromptButton,
    PromptResponse, Render, SharedString, Window, div, prelude::*, px,
};

/// Lets the app ask its questions in the colours of the theme. Tests go
/// without, as they can only answer those of the platform.
pub fn set_prompts(cx: &mut App) {
    cx.set_prompt_builder(|_, title, detail, answers, handle, window, cx| {
        let prompt = cx.new(|cx| Prompt {
            title: title.to_owned().into(),
            detail: detail.map(|detail| detail.to_owned().into()),
            answers: answers.to_vec(),
            focus: cx.focus_handle(),
        });
        handle.with_view(prompt, window, cx)
    });
}

struct Prompt {
    title: SharedString,
    detail: Option<SharedString>,
    answers: Vec<PromptButton>,
    focus: FocusHandle,
}

impl EventEmitter<PromptResponse> for Prompt {}

impl Focusable for Prompt {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Prompt {
    /// Enter gives the first answer, and Escape the last, which changes nothing.
    fn press(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let answer = match event.keystroke.key.as_str() {
            // It may be held since before the question.
            "enter" if !event.is_held => 0,
            "escape" => self.answers.len().saturating_sub(1),
            _ => return,
        };
        cx.stop_propagation();
        cx.emit(PromptResponse(answer));
    }
}

impl Render for Prompt {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let answers = self.answers.iter().enumerate().map(|(index, answer)| {
            let main = index == 0;
            let back = if main { theme::PRESSED } else { theme::HOVERED };
            div()
                .id(index)
                .debug_selector(|| format!("answer-{index}"))
                .h(ui(28.))
                .px_3()
                .flex()
                .flex_none()
                .items_center()
                .rounded(px(4.))
                .border_1()
                .border_color(rgb(theme::CONTROL_LINE))
                .cursor_pointer()
                .bg(rgb(back))
                .hover(|style| style.bg(rgb(theme::SELECTED)))
                .child(answer.label().clone())
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(PromptResponse(index));
                    cx.stop_propagation();
                }))
        });
        let question = div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::press))
            .w(ui(400.))
            .max_w_full()
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .bg(rgb(theme::HOVERED))
            .border_1()
            .border_color(rgb(theme::CONTROL_LINE))
            .rounded(ui(6.))
            .shadow_lg()
            .child(
                div()
                    .w_full()
                    .text_size(ui(15.))
                    .line_height(ui(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.title.clone()),
            )
            .children(self.detail.clone().map(|detail| {
                // As wide as the box, so that long paths are broken.
                div().w_full().text_color(rgb(theme::MUTED)).child(detail)
            }))
            .child(
                div()
                    .w_full()
                    .mt_2()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap_2()
                    .children(answers),
            );
        // It is not inside the window's own view, and inherits nothing.
        div()
            .size_full()
            .occlude()
            .cursor_default()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::black().opacity(0.45))
            .text_color(rgb(theme::TEXT))
            .font_family(theme::ui_font())
            .text_size(ui(13.))
            .line_height(ui(18.))
            .child(question)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tests::open;
    use gpui::{Modifiers, PromptLevel, TestAppContext};

    #[gpui::test]
    fn clicks_and_keys_answer(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (_, cx) = open(directory.path(), ["a\n", "b\n"], cx);
        let mut answer = cx.update(|window, cx| {
            set_prompts(cx);
            let answers = ["Remove", "Cancel"];
            window.prompt(PromptLevel::Warning, "Remove?", None, &answers, cx)
        });
        cx.run_until_parked();
        assert!(cx.update(|window, _| window.has_active_prompt()));
        let cancel = cx.debug_bounds("answer-1").unwrap();
        cx.simulate_click(cancel.center(), Modifiers::default());
        assert_eq!(answer.try_recv(), Ok(Some(1)));
        assert!(!cx.update(|window, _| window.has_active_prompt()));

        for (key, expected) in [("enter", 0), ("escape", 2)] {
            let mut answer = cx.update(|window, cx| {
                let answers = ["Save", "Don't save", "Cancel"];
                window.prompt(PromptLevel::Warning, "Save?", None, &answers, cx)
            });
            cx.run_until_parked();
            cx.simulate_keystrokes(key);
            assert_eq!(answer.try_recv(), Ok(Some(expected)));
        }
    }
}
