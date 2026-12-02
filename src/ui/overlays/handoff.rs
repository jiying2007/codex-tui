use super::{AppState, Block, Clear, Frame, Line, Paragraph, sanitize_inline, truncate_display};

/// Do not authorize a SEND whose exact preview cannot fit on the terminal.
pub(super) fn render(frame: &mut Frame<'_>, app: &AppState) {
    use crate::text::display_width;
    use unicode_segmentation::UnicodeSegmentation;
    let area = frame.area();
    let width = usize::from(area.width.saturating_sub(2));
    let mut lines = vec![
        format!("> {}", app.input_buffer),
        "KEY ALIAS text / #index / @index reply / #0,#1 / !#index call; Esc".into(),
    ];
    lines.extend(app.handoff_preview_lines());
    if let Some(notice) = &app.mutation_notice {
        lines.push(truncate_display(&sanitize_inline(notice), width));
    }
    let mut wrapped = Vec::new();
    for value in lines {
        let text = sanitize_inline(&value);
        let mut line = String::new();
        let mut used = 0;
        for grapheme in text.graphemes(true) {
            let columns = display_width(grapheme);
            if used + columns > width && !line.is_empty() {
                wrapped.push(Line::from(std::mem::take(&mut line)));
                used = 0;
            }
            line.push_str(grapheme);
            used += columns;
        }
        wrapped.push(Line::from(line));
    }
    let fits = width >= 20 && wrapped.len() <= usize::from(area.height.saturating_sub(2));
    app.set_handoff_preview_visible(fits);
    if !fits {
        wrapped = vec![Line::from(
            "Resize terminal to see the complete preview. SEND disabled.",
        )];
    }
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(wrapped).block(Block::bordered().title(" Directed handoff / 定向交接 ")),
        area,
    );
}
