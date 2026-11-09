//! The MCP pane: what Kognit's MCP server (`mcp.rs`) is doing.
//!
//! The server lends Kognit's tools to ACP agents. This pane shows whether
//! it is running, which agent connected, and every tool call: the tool,
//! its arguments, a clock while it runs, then how it ended and what it
//! returned. Click a call for the details. Commands from `run_command`
//! also have a row in the Tasks pane, with their output; this pane is the
//! one place that lists *every* call (recall, screenshot...) and what the
//! agent got back.

use std::collections::HashSet;
use std::time::Duration;

use serde_json::Value;

use crate::mcp::{Activity, Call, Log};
use crate::theme::Palette;

#[derive(Default)]
pub struct McpPane {
    /// Calls whose details are open, by `Call::id`.
    open: HashSet<u64>,
}

impl McpPane {
    pub fn ui(&mut self, ui: &mut egui::Ui, p: &Palette, activity: &Activity) {
        let mut clear = false;
        // Drawn while holding the record's lock: the server waits for it
        // only when it records something, and a frame is short.
        let running = activity.with(|log| {
            self.header(ui, p, log, &mut clear);
            ui.add_space(4.0);
            self.calls(ui, p, log);
            log.calls.iter().any(Call::running)
        });
        if clear {
            activity.clear_calls();
            self.open.clear();
        }
        if running {
            // Keep the clocks of running calls ticking.
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        }
    }

    /// The server's state: where it listens, who connected, what it refused.
    fn header(&self, ui: &mut egui::Ui, p: &Palette, log: &Log, clear: &mut bool) {
        let Some(address) = &log.address else {
            ui.label(
                egui::RichText::new(
                    "Not running yet. Kognit starts it with the first ACP agent (Claude \
                     Code and the like) and lends that agent its own tools through it: \
                     run_command with a Tasks row, get_diagnostics, screenshot and more.",
                )
                .color(p.muted),
            );
            return;
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new("Kognit's tools").strong());
            ui.label(egui::RichText::new(format!("· serving at {address}")).color(p.muted))
                .on_hover_text(format!(
                    "Lent to the ACP agent Kognit runs: {}. Local only, and only with \
                     the secret token Kognit gave that agent.",
                    crate::mcp::TOOLS.join(", ")
                ));
            if !log.calls.is_empty()
                && ui
                    .small_button("Clear")
                    .on_hover_text("Forget the calls listed so far")
                    .clicked()
            {
                *clear = true;
            }
        });
        match log.clients.last() {
            Some(c) => {
                let earlier = match log.clients.len() - 1 {
                    0 => String::new(),
                    1 => " (and once before)".into(),
                    n => format!(" (and {n} times before)"),
                };
                ui.label(
                    egui::RichText::new(format!(
                        "Connected: {} {} at {}, MCP {}{earlier}",
                        c.name, c.version, c.at, c.protocol
                    ))
                    .color(p.muted),
                );
            }
            None => {
                ui.label(egui::RichText::new("No agent has connected yet.").color(p.muted));
            }
        }
        if log.refused > 0 {
            let plural = if log.refused == 1 { "" } else { "s" };
            ui.label(
                egui::RichText::new(format!(
                    "Refused {} request{plural} without the token",
                    log.refused
                ))
                .color(p.warn),
            )
            .on_hover_text(
                "Something on this computer, or a web page, tried to use the server \
                 without the token Kognit gives its agent, and was turned away.",
            );
        }
    }

    /// Every call, newest first; a click opens or closes its details.
    fn calls(&mut self, ui: &mut egui::Ui, p: &Palette, log: &Log) {
        if log.calls.is_empty() {
            if log.address.is_some() {
                ui.label(
                    egui::RichText::new("No tool calls yet. Each one the agent makes shows here.")
                        .color(p.muted),
                );
            }
            return;
        }
        // egui's default scroll bar floats over the content, right where
        // each row's duration sits. A solid bar takes a column of its own
        // (as in the side bar's Open list). Set on this pane's `ui` only.
        ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
        egui::ScrollArea::vertical()
            .id_salt("mcp_calls")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for call in log.calls.iter().rev() {
                    self.call_row(ui, p, call);
                }
            });
    }

    fn call_row(&mut self, ui: &mut egui::Ui, p: &Palette, call: &Call) {
        let open = self.open.contains(&call.id);
        let (mark, colour) = if call.running() {
            ("⏳", p.accent)
        } else if call.failed {
            ("✗", p.err)
        } else {
            ("✓", p.ok)
        };
        let time = match call.took {
            Some(d) => crate::tasks::format_elapsed(d),
            None => crate::tasks::format_elapsed(call.started.elapsed()),
        };
        let row = ui
            .horizontal(|ui| {
                ui.label(egui::RichText::new(mark).color(colour));
                ui.label(egui::RichText::new(&call.tool).monospace().strong());
                // Time and duration on the right; the summary takes what is
                // left between and is cut short to fit a narrow pane.
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(egui::RichText::new(time).monospace().color(p.muted));
                    ui.label(egui::RichText::new(&call.at).small().color(p.muted));
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(summary(&call.args)).color(p.muted),
                            )
                            .truncate(),
                        );
                    });
                });
            })
            .response;
        // The whole row is the click target.
        let click = ui.interact(
            row.rect,
            // Call ids are unique for the whole session, so this id is too.
            egui::Id::unique("mcp_call").with(call.id),
            egui::Sense::click(),
        );
        if click.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if click
            .on_hover_text(if open {
                "Hide the details"
            } else {
                "Show the arguments and the result"
            })
            .clicked()
        {
            if open {
                self.open.remove(&call.id);
            } else {
                self.open.insert(call.id);
            }
        }
        if open {
            details(ui, p, call);
        }
    }
}

/// The arguments and result of one call, indented under its row.
fn details(ui: &mut egui::Ui, p: &Palette, call: &Call) {
    egui::Frame::new()
        .fill(p.raised)
        .inner_margin(egui::Margin::same(6))
        .corner_radius(4.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(egui::RichText::new("Arguments").small().color(p.muted));
            let args = match &call.args {
                Value::Object(m) if m.is_empty() => "(none)".to_owned(),
                v => serde_json::to_string_pretty(v).unwrap_or_default(),
            };
            ui.add(egui::Label::new(egui::RichText::new(args).monospace()).wrap());
            ui.add_space(4.0);
            let heading = if call.running() {
                "Result: still running"
            } else if call.failed {
                "Result: failed"
            } else {
                "Result"
            };
            ui.label(egui::RichText::new(heading).small().color(p.muted));
            if !call.running() {
                egui::ScrollArea::vertical()
                    .id_salt(("mcp_result", call.id))
                    .max_height(240.0)
                    .show(ui, |ui| {
                        let text = egui::RichText::new(&call.result).monospace();
                        let text = if call.failed { text.color(p.err) } else { text };
                        ui.add(egui::Label::new(text).wrap());
                    });
            }
        });
    ui.add_space(2.0);
}

/// One line about a call's arguments: the command for `run_command`,
/// otherwise `key: value` pairs.
fn summary(args: &Value) -> String {
    if let Some(command) = args["command"].as_str() {
        return command.to_owned();
    }
    let Value::Object(map) = args else {
        return String::new();
    };
    map.iter()
        .map(|(k, v)| match v {
            Value::String(s) => format!("{k}: {s}"),
            other => format!("{k}: {other}"),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_call_is_summed_up_by_its_command_or_its_arguments() {
        assert_eq!(
            summary(&json!({ "command": "cargo test", "log_name": "t" })),
            "cargo test"
        );
        // (Key order depends on serde_json's features, so one key here.)
        assert_eq!(summary(&json!({ "last": 20 })), "last: 20");
        assert_eq!(summary(&json!({ "name": "build" })), "name: build");
        assert_eq!(summary(&json!({})), "");
    }
}
