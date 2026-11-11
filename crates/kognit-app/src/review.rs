//! The review pane: Claude's proposed changes as a diff, hunk by hunk, with
//! Accept and Reject on each. Shown in place of the editor until the user
//! applies or discards.

use kognit_core::{Decision, DiffReview, LineKind};

/// What the user decided this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewAction {
    None,
    /// Apply accepted hunks; pending ones count as rejected.
    Apply,
    /// Throw the whole proposal away.
    Discard,
    /// Finish this file and every file waiting behind it, accepting what
    /// has not been decided. What was rejected in this file stays so.
    ApplySet,
    /// Finish this file and every file waiting behind it, rejecting every
    /// change.
    DiscardSet,
}

/// `applied`: the changes are already in the file (an external agent wrote
/// them); the review is about keeping or reverting rather than applying.
/// `place`: (this file's number, how many files the run changed). Files are
/// reviewed one at a time, so with more than one the header says where the
/// user is and that Finish brings up the next.
pub fn review_ui(
    ui: &mut egui::Ui,
    review: &mut DiffReview,
    applied: bool,
    place: (usize, usize),
    // "Reject all files" has been clicked once and waits for the second
    // click: it undoes a whole run's work, so one slip must not do it.
    reject_all_armed: &mut bool,
) -> ReviewAction {
    let (file_nr, files) = place;
    let more = files.saturating_sub(file_nr);
    let mut action = ReviewAction::None;
    let total = review.hunks.len();
    let plural = if total == 1 { "" } else { "s" };

    ui.horizontal(|ui| {
        if applied {
            ui.strong(format!("The agent made {total} change{plural}"));
        } else {
            ui.strong(format!("Claude proposes {total} change{plural}"));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let discard_label = if applied { "Revert all" } else { "Discard all" };
            if ui.button(discard_label).clicked() {
                action = ReviewAction::Discard;
            }
            let accepted = review.count(Decision::Accepted);
            let rest = total - accepted;
            // The one button that ends the review: filled in the accent so
            // it reads as the next step; Accept/Reject only mark changes.
            let apply_label = if applied {
                format!("Finish: keep {accepted}, revert {rest}")
            } else {
                format!("Finish: apply {accepted}, skip {rest}")
            };
            let palette = crate::theme::palette(ui.ctx());
            if ui
                .add_enabled(
                    accepted > 0 || applied,
                    egui::Button::new(egui::RichText::new(apply_label).color(palette.base))
                        .fill(palette.accent),
                )
                .on_hover_text(if applied {
                    "Rejected and undecided changes are reverted; the review closes"
                } else {
                    "Undecided changes are left out; the review closes"
                })
                .clicked()
            {
                action = ReviewAction::Apply;
            }
            ui.separator();
            if ui.button("Reject all").clicked() {
                review.set_all(Decision::Rejected);
            }
            if ui.button("Accept all").clicked() {
                review.set_all(Decision::Accepted);
            }
        });
    });
    // With files still waiting: finish this one and all of them at once.
    if more > 0 {
        let left = more + 1; // this file and those behind it
        ui.horizontal(|ui| {
            ui.weak(format!("All {left} files:"));
            if ui
                .button("Accept all files")
                .on_hover_text(format!(
                    "Finish this file and the {more} after it, accepting every change \
                     not yet decided. What you rejected in this file stays rejected."
                ))
                .clicked()
            {
                *reject_all_armed = false;
                action = ReviewAction::ApplySet;
            }
            let palette = crate::theme::palette(ui.ctx());
            let reject = if *reject_all_armed {
                egui::RichText::new(format!("Click again to reject all {left} files"))
                    .color(palette.err)
            } else {
                egui::RichText::new("Reject all files")
            };
            let effect = if applied {
                "Every change in this file and the files after it is reverted."
            } else {
                "No change in this file or the files after it is applied."
            };
            if ui
                .button(reject)
                .on_hover_text(format!("{effect} Asks for a second click."))
                .clicked()
            {
                if *reject_all_armed {
                    action = ReviewAction::DiscardSet;
                }
                // The first click arms it; the second (just taken) disarms.
                *reject_all_armed = !*reject_all_armed;
            }
        });
    }
    // On a line of its own: beside the heading it ran under the buttons
    // when the pane was narrow.
    if files > 1 {
        let palette = crate::theme::palette(ui.ctx());
        ui.colored_label(palette.accent, queue_label(file_nr, files));
    }
    ui.weak(format!(
        "{} accepted, {} rejected, {} undecided. Mark each change, then Finish{}. {}",
        review.count(Decision::Accepted),
        review.count(Decision::Rejected),
        review.count(Decision::Pending),
        if more > 0 {
            " to go on to the next file"
        } else {
            ""
        },
        if applied {
            "Changes are already in the file; rejected ones are reverted."
        } else {
            "Undecided changes are not applied."
        }
    ));
    ui.separator();

    // Colours that read on both light and dark themes: a faint tint for the
    // row background and a stronger one for the +/- gutter.
    let palette = crate::theme::palette(ui.ctx());
    let (add_bg, del_bg) = palette.diff_tints();

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (i, hunk) in review.hunks.iter_mut().enumerate() {
                let frame_stroke = match hunk.decision {
                    Decision::Pending => ui.visuals().widgets.noninteractive.bg_stroke,
                    Decision::Accepted => egui::Stroke::new(1.5, palette.ok),
                    Decision::Rejected => egui::Stroke::new(1.5, ui.visuals().error_fg_color),
                };
                egui::Frame::group(ui.style())
                    .stroke(frame_stroke)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "Change {} of {total}   lines {}–{}   +{} −{}",
                                    i + 1,
                                    hunk.old_range.start + 1,
                                    hunk.old_range.end.max(hunk.old_range.start + 1),
                                    hunk.added(),
                                    hunk.removed()
                                ))
                                .small()
                                .weak(),
                            );
                            // The decision, in words and a glyph, so a
                            // marked change is unmistakable at a glance.
                            let (glyph, word, colour) = match (hunk.decision, applied) {
                                (Decision::Pending, _) => ("●", "undecided", palette.muted),
                                (Decision::Accepted, true) => ("✓", "keep", palette.ok),
                                (Decision::Accepted, false) => ("✓", "apply", palette.ok),
                                (Decision::Rejected, true) => ("✗", "revert", palette.err),
                                (Decision::Rejected, false) => ("✗", "skip", palette.err),
                            };
                            ui.label(
                                egui::RichText::new(format!("{glyph} {word}"))
                                    .small()
                                    .strong()
                                    .color(colour),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    // Two toggles that behave like radio buttons.
                                    if ui
                                        .selectable_label(
                                            hunk.decision == Decision::Rejected,
                                            "Reject",
                                        )
                                        .clicked()
                                    {
                                        hunk.decision = Decision::Rejected;
                                    }
                                    if ui
                                        .selectable_label(
                                            hunk.decision == Decision::Accepted,
                                            "Accept",
                                        )
                                        .clicked()
                                    {
                                        hunk.decision = Decision::Accepted;
                                    }
                                },
                            );
                        });
                        ui.add_space(2.0);

                        // A decided change steps back a little; the undecided
                        // ones are the ones still asking for a look.
                        if hunk.decision != Decision::Pending {
                            ui.set_opacity(0.6);
                        }
                        // The diff lines themselves. Spacing is tightened so
                        // the block reads like a terminal diff.
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for line in &hunk.lines {
                            let (gutter, bg) = match line.kind {
                                LineKind::Context => (" ", egui::Color32::TRANSPARENT),
                                LineKind::Added => ("+", add_bg),
                                LineKind::Removed => ("-", del_bg),
                            };
                            egui::Frame::NONE.fill(bg).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                let text = format!("{gutter} {}", line.text);
                                let rich = egui::RichText::new(text).monospace();
                                let rich = if line.kind == LineKind::Context {
                                    rich.weak()
                                } else {
                                    rich
                                };
                                ui.add(
                                    egui::Label::new(rich).wrap_mode(egui::TextWrapMode::Extend),
                                );
                            });
                        }
                    });
                ui.add_space(8.0);
            }
        });

    action
}

/// The header's "where am I" line when a run changed several files.
fn queue_label(file_nr: usize, files: usize) -> String {
    let more = files.saturating_sub(file_nr);
    if more == 0 {
        format!("Queued edits: file {file_nr} of {files} (the last)")
    } else {
        format!("Queued edits: file {file_nr} of {files} ({more} more after Finish)")
    }
}

#[cfg(test)]
mod tests {
    use super::queue_label;

    #[test]
    fn the_queue_line_counts_what_is_left() {
        assert_eq!(
            queue_label(1, 3),
            "Queued edits: file 1 of 3 (2 more after Finish)"
        );
        assert_eq!(queue_label(3, 3), "Queued edits: file 3 of 3 (the last)");
    }
}
