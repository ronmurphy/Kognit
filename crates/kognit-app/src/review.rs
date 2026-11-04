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
}

/// `applied`: the changes are already in the file (an external agent wrote
/// them); the review is about keeping or reverting rather than applying.
pub fn review_ui(ui: &mut egui::Ui, review: &mut DiffReview, applied: bool) -> ReviewAction {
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
            let apply_label = if applied {
                format!("Keep {accepted}, revert the rest")
            } else {
                format!("Apply {accepted} accepted")
            };
            if ui
                .add_enabled(accepted > 0 || applied, egui::Button::new(apply_label))
                .on_hover_text(if applied {
                    "Rejected and undecided changes are reverted"
                } else {
                    "Undecided changes are left out"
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
    ui.weak(format!(
        "{} accepted, {} rejected, {} undecided. {}",
        review.count(Decision::Accepted),
        review.count(Decision::Rejected),
        review.count(Decision::Pending),
        if applied {
            "Changes are already in the file; reject to revert."
        } else {
            "Undecided changes are not applied."
        }
    ));
    ui.separator();

    // Colours that read on both light and dark themes: a faint tint for the
    // row background and a stronger one for the +/- gutter.
    let dark = ui.visuals().dark_mode;
    let (add_bg, del_bg) = if dark {
        (
            egui::Color32::from_rgba_unmultiplied(40, 120, 60, 60),
            egui::Color32::from_rgba_unmultiplied(150, 50, 50, 60),
        )
    } else {
        (
            egui::Color32::from_rgba_unmultiplied(120, 220, 140, 90),
            egui::Color32::from_rgba_unmultiplied(250, 150, 150, 90),
        )
    };

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (i, hunk) in review.hunks.iter_mut().enumerate() {
                let frame_stroke = match hunk.decision {
                    Decision::Pending => ui.visuals().widgets.noninteractive.bg_stroke,
                    Decision::Accepted => {
                        egui::Stroke::new(1.5, egui::Color32::from_rgb(90, 170, 90))
                    }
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
