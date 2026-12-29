//! The Workers page: machines that help this one, and this one helping another.

use super::*;
use crate::workers::helper::{self, Status};
use crate::workers::host::WorkerRecord;
use crate::workers::protocol::{CODE_DIGITS, DEFAULT_PORT, MAX_CONCURRENCY};

const LINE: f32 = 11.5;

fn primary(ui: &mut egui::Ui, pal: &Palette, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).size(12.5).color(pal.on_accent))
            .fill(pal.accent_fill)
            .corner_radius(8),
    )
}

fn small(ui: &mut egui::Ui, text: impl Into<String>, color: Color32) {
    ui.label(RichText::new(text).size(LINE).color(color));
}

/// A short column heading or figure: it must stay on one line even when the column is
/// nearly out of width, or it breaks into a column of single letters.
fn small_line(ui: &mut egui::Ui, text: impl Into<String>, color: Color32) {
    ui.add(egui::Label::new(RichText::new(text).size(LINE).color(color)).wrap_mode(egui::TextWrapMode::Extend));
}

fn card(ui: &mut egui::Ui, pal: &Palette, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::NONE
        .fill(pal.panel)
        .corner_radius(14)
        .stroke(Stroke::new(1.0_f32, pal.divide))
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
    ui.add_space(10.0);
}

fn meter(ui: &mut egui::Ui, pal: &Palette, label: &str, share: f64) {
    small(ui, label, pal.ink4);
    ui.add(
        egui::ProgressBar::new(share as f32)
            .desired_width(120.0)
            .fill(pal.accent)
            .text(RichText::new(format!("{:.0}%", share * 100.0)).size(10.5)),
    );
}

fn encoder_chips(ui: &mut egui::Ui, pal: &Palette, encoders: &[String]) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
        for e in encoders {
            pill(ui, pal, &encoder_name(e), pal.ink3, pal.raised);
        }
        if encoders.is_empty() {
            small(ui, "No video encoder works there", pal.warn);
        }
    });
}

/// `hevc_nvenc` means little to most people; "HEVC on NVIDIA" does.
fn encoder_name(id: &str) -> String {
    let (codec, maker) = match id {
        "libx265" => ("HEVC", "processor"),
        "libx264" => ("H.264", "processor"),
        "libsvtav1" => ("AV1", "processor"),
        other => {
            let Some((codec, maker)) = other.split_once('_') else { return other.into() };
            let codec = match codec {
                "hevc" => "HEVC",
                "h264" => "H.264",
                "av1" => "AV1",
                c => c,
            };
            let maker = match maker {
                "nvenc" => "NVIDIA",
                "amf" => "AMD",
                "qsv" => "Intel",
                "vaapi" => "VAAPI",
                "videotoolbox" => "Apple",
                m => m,
            };
            (codec, maker)
        }
    };
    format!("{codec} · {maker}")
}

impl App {
    pub(super) fn workers(&mut self, ui: &mut egui::Ui, pal: &Palette, actions: &mut Vec<Action>) {
        self.host_section(ui, pal, actions);
        ui.add_space(8.0);
        self.helper_section(ui, pal, actions);
    }

    // ── others helping this computer ─────────────────────────────────────────

    fn host_section(&mut self, ui: &mut egui::Ui, pal: &Palette, actions: &mut Vec<Action>) {
        let view = self.host.view();
        let mut on = self.state.settings.remote_workers;
        let mut port = self.state.settings.worker_port;

        ui.label(RichText::new("Machines that help this computer").size(12.5).strong().color(pal.ink2));
        ui.add_space(6.0);
        card(ui, pal, |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(&mut on, RichText::new("Let paired machines encode for this one").size(12.5));
                if on {
                    ui.add_space(14.0);
                    small(ui, "Port", pal.ink4);
                    ui.add(
                        egui::DragValue::new(&mut port)
                            .range(1024..=65535)
                            .speed(0.0)
                            .update_while_editing(false),
                    );
                    let (text, fg, bg) = if self.host.is_open() {
                        ("Open", pal.ok, pal.ok_soft)
                    } else if self.live {
                        ("Closed", pal.bad, pal.bad_soft)
                    } else {
                        ("Preview", pal.ink4, pal.raised)
                    };
                    pill(ui, pal, text, fg, bg);
                }
            });
            small(
                ui,
                if on {
                    "Works with another copy of this app and with the Optimisarr sidecar for Windows and macOS. Films travel over your network without encryption, so only do this at home or through a VPN."
                } else {
                    "A faster computer on your network can do the encoding. It gets one film at a time, sends the result back, and this computer checks it before anything is replaced."
                },
                pal.ink4,
            );
            if !self.host.error.is_empty() {
                ui.add_space(6.0);
                notice(ui, pal, &self.host.error);
                ui.add_space(4.0);
                if ui.button("Try again").clicked() {
                    self.host.retry_door();
                }
            }
            if !on {
                return;
            }
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(8.0);
            match &view.code {
                Some(code) => {
                    let left = ((code.expires_ms - now_ms()) / 1000).max(0);
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            small(ui, "PAIRING CODE", pal.ink4);
                            ui.label(RichText::new(code.grouped()).size(32.0).strong().monospace().color(pal.ink));
                            small(
                                ui,
                                format!("Works once, for another {}:{:02}", left / 60, left % 60),
                                pal.ink4,
                            );
                            ui.horizontal(|ui| {
                                if ui.small_button("New code").clicked() {
                                    self.host.issue_code();
                                }
                                if ui.small_button("Cancel").clicked() {
                                    self.host.cancel_code();
                                }
                            });
                        });
                        ui.add_space(30.0);
                        ui.vertical(|ui| {
                            small(ui, "ON THE OTHER MACHINE, TYPE THIS ADDRESS AND THE CODE", pal.ink4);
                            ui.add_space(4.0);
                            for ip in self.lan.iter().take(3) {
                                let address = format!("http://{ip}:{port}");
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(&address).size(14.0).monospace().color(pal.ink));
                                    if ui.small_button("Copy").clicked() {
                                        ui.ctx().copy_text(address.clone());
                                    }
                                });
                            }
                            if self.lan.is_empty() {
                                small(ui, "This computer does not seem to be on a network.", pal.warn);
                            }
                            small(ui, "If your system asks, allow connections on private networks.", pal.ink4);
                        });
                    });
                }
                None => {
                    ui.horizontal(|ui| {
                        let ready = self.host.is_open();
                        ui.add_enabled_ui(ready, |ui| {
                            if primary(ui, pal, "Pair a machine").clicked() {
                                self.host.issue_code();
                                self.lan = crate::workers::lan_addresses();
                            }
                        });
                        small(ui, "Shows a code to type on the other machine.", pal.ink4);
                    });
                }
            }
        });
        let s = &mut self.state.settings;
        if s.remote_workers != on || s.worker_port != port {
            s.remote_workers = on;
            s.worker_port = port;
            self.dirty = true;
        }

        if on && view.workers.is_empty() {
            empty(
                ui,
                pal,
                "No machines paired yet",
                "Press Pair a machine, then type the code on the other computer. Films keep encoding here until one joins.",
            );
            ui.add_space(10.0);
        }
        for w in &view.workers {
            self.worker_card(ui, pal, w, &view.leases, actions);
        }
    }

    fn worker_card(
        &mut self,
        ui: &mut egui::Ui,
        pal: &Palette,
        w: &WorkerRecord,
        leases: &[crate::workers::host::Lease],
        actions: &mut Vec<Action>,
    ) {
        let now = now_ms();
        let online = w.online(now);
        let mine: Vec<_> = leases.iter().filter(|l| l.worker_id == w.id).collect();
        card(ui, pal, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&w.name).size(15.0).strong().color(pal.ink));
                let (text, fg, bg) = if w.revoked() {
                    ("Disconnected", pal.ink4, pal.raised)
                } else if !online {
                    ("Offline", pal.ink4, pal.raised)
                } else if w.draining {
                    ("Not taking work", pal.warn, pal.warn_soft)
                } else {
                    ("Online", pal.ok, pal.ok_soft)
                };
                pill(ui, pal, text, fg, bg);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if w.revoked() {
                        if ui.button("Remove from list").clicked() {
                            self.host.forget(w.id);
                        }
                        return;
                    }
                    if ui.button("Disconnect").clicked() {
                        actions.push(Action::AskRevoke(w.id));
                    }
                    let label = if w.draining { "Take work again" } else { "Stop taking work" };
                    if ui
                        .button(label)
                        .on_hover_text("What it is doing now is finished first")
                        .clicked()
                    {
                        self.host.set_draining(w.id, !w.draining);
                    }
                });
            });
            let mut facts: Vec<String> = Vec::new();
            for f in [w.caps.operating_system.clone(), w.caps.architecture.clone(), w.caps.sidecar_version.clone().unwrap_or_default()] {
                if !f.is_empty() {
                    facts.push(f);
                }
            }
            facts.push(format!("up to {} at once", w.caps.max_concurrency.max(0)));
            facts.push(count(w.delivered as usize, "film") + " delivered");
            facts.push(format!("paired {}", fmt_ago(w.paired_at / 1000)));
            if !online && !w.revoked() {
                facts.push(format!("last seen {}", fmt_ago(w.last_seen / 1000)));
            }
            small(ui, facts.join(" · "), pal.ink4);
            if w.revoked() {
                return;
            }
            ui.add_space(6.0);
            encoder_chips(ui, pal, &w.caps.video_encoders);
            if online {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if let Some(cpu) = w.cpu {
                        meter(ui, pal, "Processor", cpu);
                    }
                    if let Some(gpu) = w.gpu {
                        meter(ui, pal, "Graphics", gpu);
                    }
                    small(ui, format!("{} free there", fmt_size(w.caps.free_scratch_bytes.max(0) as u64)), pal.ink4);
                });
            }
            for l in &mine {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(ellipsize(&l.title(), 54)).size(12.5).color(pal.ink));
                    small(ui, l.stage.map_or("Starting", |s| s.label()), pal.ink4);
                });
                ui.add(
                    egui::ProgressBar::new(l.progress() as f32)
                        .desired_width(ui.available_width())
                        .fill(pal.accent)
                        .text(RichText::new(format!("{:.0}%", l.progress() * 100.0)).size(11.0)),
                );
            }
            if online && mine.is_empty() && !w.draining {
                ui.add_space(6.0);
                small(ui, "Waiting for a film", pal.ink4);
            }
            if !w.last_problem.is_empty() {
                ui.add_space(6.0);
                small(
                    ui,
                    format!("{} ({})", w.last_problem, fmt_ago(w.last_problem_at / 1000)),
                    pal.warn,
                );
            }
        });
    }

    // ── this computer helping another ────────────────────────────────────────

    fn helper_section(&mut self, ui: &mut egui::Ui, pal: &Palette, actions: &mut Vec<Action>) {
        let view = self.helper.view();
        ui.label(RichText::new("Use this computer to help another one").size(12.5).strong().color(pal.ink2));
        ui.add_space(6.0);
        card(ui, pal, |ui| match &view.link {
            Some(link) => self.helping(ui, pal, &view, link, actions),
            None => self.join_form(ui, pal, &view),
        });
    }

    fn join_form(&mut self, ui: &mut egui::Ui, pal: &Palette, view: &helper::View) {
        let joining = view.status == Status::Joining;
        small(
            ui,
            "On the other Optimisarr, open Workers and ask for a pairing code. It can be this app or the Docker version.",
            pal.ink4,
        );
        small(
            ui,
            "The Docker version only sends films here from libraries with a fixed quality. Its adaptive VMAF setting needs scoring tools this app does not have.",
            pal.ink4,
        );
        ui.add_space(8.0);
        ui.add_enabled_ui(!joining, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    small(ui, "Its address", pal.ink4);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.join.server)
                            .hint_text(hint(pal, &format!("192.168.1.20:{DEFAULT_PORT}")))
                            .desired_width(270.0),
                    );
                });
                ui.vertical(|ui| {
                    small(ui, "Code", pal.ink4);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.join.code)
                            .hint_text(hint(pal, "1234 5678"))
                            .char_limit(CODE_DIGITS + 4)
                            .desired_width(120.0),
                    );
                });
                ui.vertical(|ui| {
                    small_line(ui, "Films at once", pal.ink4);
                    ui.add(egui::DragValue::new(&mut self.join.concurrency).range(1..=MAX_CONCURRENCY));
                });
                ui.vertical(|ui| {
                    small(ui, " ", pal.ink4);
                    let digits = self.join.code.chars().filter(char::is_ascii_digit).count();
                    let ready = digits == CODE_DIGITS && !self.join.server.trim().is_empty();
                    ui.add_enabled_ui(ready && self.live, |ui| {
                        if primary(ui, pal, if joining { "Connecting…" } else { "Connect" }).clicked() {
                            let j = &self.join;
                            self.helper.join(&j.server, &j.code, j.concurrency);
                        }
                    });
                });
            });
        });
        if !view.detail.is_empty() {
            ui.add_space(6.0);
            small(ui, &view.detail, if joining { pal.ink4 } else { pal.bad });
        }
    }

    fn helping(
        &mut self,
        ui: &mut egui::Ui,
        pal: &Palette,
        view: &helper::View,
        link: &helper::Link,
        actions: &mut Vec<Action>,
    ) {
        if !self.join.code.is_empty() {
            self.join.code.clear();
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new(&link.server).size(15.0).strong().color(pal.ink));
            let (text, fg, bg) = match view.status {
                Status::Online if link.paused => ("Paused", pal.warn, pal.warn_soft),
                Status::Online => ("Connected", pal.ok, pal.ok_soft),
                Status::Draining => ("Told to wait", pal.warn, pal.warn_soft),
                Status::Unreachable => ("Cannot reach it", pal.bad, pal.bad_soft),
                _ => ("Connecting…", pal.ink4, pal.raised),
            };
            pill(ui, pal, text, fg, bg);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Leave").clicked() {
                    actions.push(Action::AskLeave);
                }
                if link.paused {
                    if ui.button("Take work again").clicked() {
                        self.helper.pause(false, false);
                    }
                } else if ui.button("Pause").on_hover_text("What is running now is finished first").clicked() {
                    self.helper.pause(true, false);
                }
                if !view.jobs.is_empty()
                    && ui.button("Stop now").on_hover_text("Hands the film back at once, then pauses").clicked()
                {
                    self.helper.pause(true, true);
                }
            });
        });
        small(ui, format!("Paired {}", fmt_ago(link.paired_at / 1000)), pal.ink4);
        if !view.detail.is_empty() {
            small(ui, &view.detail, pal.warn);
        }
        ui.add_space(6.0);
        match &view.caps {
            Some(c) => encoder_chips(ui, pal, &c.video_encoders),
            None => small(ui, "Trying each encoder on this computer…", pal.ink4),
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            small_line(ui, "Films at once", pal.ink4);
            let mut n = link.concurrency;
            if ui.add(egui::DragValue::new(&mut n).range(1..=MAX_CONCURRENCY)).changed() {
                self.helper.set_concurrency(n);
            }
            meter(ui, pal, "Processor", view.cpu);
        });
        for j in &view.jobs {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(ellipsize(&j.title, 54)).size(12.5).color(pal.ink));
                small(ui, format!("{} · {} · {}", j.stage.label(), encoder_name(&j.encoder), fmt_size(j.size)), pal.ink4);
                if !j.speed.is_empty() {
                    small(ui, &j.speed, pal.ink4);
                }
            });
            match j.progress {
                Some(p) => ui.add(
                    egui::ProgressBar::new(p as f32)
                        .desired_width(ui.available_width())
                        .fill(pal.accent)
                        .text(RichText::new(format!("{:.0}%", p * 100.0)).size(11.0)),
                ),
                None => ui.add(egui::Spinner::new().size(14.0)),
            };
        }
        if view.jobs.is_empty() && view.status == Status::Online && !link.paused {
            ui.add_space(6.0);
            small(ui, "Waiting for a film", pal.ink4);
        }
        if !view.past.is_empty() {
            ui.add_space(10.0);
            small(ui, "RECENT", pal.ink4);
            for p in view.past.iter().take(6) {
                ui.horizontal(|ui| {
                    let (t, fg, bg) = if p.ok { ("sent", pal.ok, pal.ok_soft) } else { ("not done", pal.warn, pal.warn_soft) };
                    pill(ui, pal, t, fg, bg);
                    ui.label(RichText::new(ellipsize(&p.title, 40)).size(12.0).color(pal.ink2));
                    small(ui, format!("{} · {}", ellipsize(&p.message, 80), fmt_ago(p.at)), pal.ink4);
                });
            }
        }
    }
}
