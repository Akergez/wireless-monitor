//! Wireless Monitor — All-in-One GUI (Server + Client + Diagnostics) built with `fiber`.

mod backend;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use backend::diagnostics::{
    CheckGroup, CheckItem, CheckStatus, LocalMonitor, detect_local_monitors, run_diagnostics,
};
use backend::luch::{self, ReceiverInfo};
use backend::runtime::Runtime;
use fiber::{
    ActiveColors, AppFrame, Banner, Choice, ChoiceEvent, ChoiceOption, ChoiceState, Collection,
    Command, Destination, Destinations, Empty, Env, InputMode, ListRow, Navigator, NavigatorState,
    Notice, Page, Pill, Purpose, Route, Screen, SectionHeader, Signal, Surface, TextField,
    TextFieldState, Toggle, Tone,
};
use gpui_adaptive_colors::{Color, Options};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::{Icon, IconName, Sizable as _, TitleBar, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, AppContext, Bounds, ClipboardItem, Context, Entity, Render, SharedString,
    Subscription, Window, WindowBounds, WindowOptions, div, px, rems, size,
};

const MIC_PORT: u16 = 47900;

#[derive(Clone, Debug, PartialEq, Eq)]
enum AppRoute {
    Server,
    Client,
    Diagnostics,
}

impl Route for AppRoute {}

struct AppShell {
    navigator: Entity<NavigatorState<AppRoute>>,
    runtime: Arc<Mutex<Runtime>>,

    // Server state
    server_online: bool,
    server_error: Option<String>,
    receivers: Vec<ReceiverInfo>,
    connecting_id: Option<String>,
    pairing_target: Option<(String, String)>,
    pairing_error: Option<String>,
    pair_code_field: Entity<TextFieldState>,
    server_mic_enabled: bool,
    max_fps: u32,
    max_fps_choice: Entity<ChoiceState>,
    add_ip_field: Entity<TextFieldState>,

    // Client state
    monitors: Vec<LocalMonitor>,
    client_running: bool,
    client_mic_enabled: bool,
    prefer_pcm: bool,
    server_ip_field: Entity<TextFieldState>,
    pairing_code: Option<String>,
    client_status_line: Option<String>,

    // Diagnostics state
    checks: Vec<CheckItem>,

    _subscriptions: Vec<Subscription>,
}

impl AppShell {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let navigator = cx.new(|_| NavigatorState::new(AppRoute::Server));

        let fps_options = vec![
            ChoiceOption::new("60", "60 Гц").detail("Оптимально для CPU (Apple M1)"),
            ChoiceOption::new("75", "75 Гц").detail("Для Full HD 75 Гц"),
            ChoiceOption::new("120", "120 Гц").detail("Рекомендуется VA-API / NVENC"),
            ChoiceOption::new("240", "240 Гц").detail("Максимальная частота (2K 240 Гц)"),
        ];
        let max_fps_choice =
            cx.new(|cx| ChoiceState::new(fps_options, Some("60".into()), window, cx));

        let add_ip_field = cx.new(|cx| {
            let mut f = TextFieldState::new(Purpose::Plain, window, cx);
            f.set_placeholder("192.168.1.50 или luch://...", window, cx);
            f
        });

        let pair_code_field = cx.new(|cx| {
            let mut f = TextFieldState::new(Purpose::Number, window, cx);
            f.set_placeholder("6-значный код с экрана клиента (например 482915)", window, cx);
            f
        });

        let server_ip_field = cx.new(|cx| {
            let mut f = TextFieldState::new(Purpose::Plain, window, cx);
            f.set_placeholder("192.168.1.10 (IP сервера для микрофона)", window, cx);
            f
        });

        let subs = vec![cx.subscribe(
            &max_fps_choice,
            |this, _state, event: &ChoiceEvent, cx| {
                let ChoiceEvent::Change(val) = event;
                if let Ok(fps) = val.parse::<u32>() {
                    this.max_fps = fps;
                    cx.notify();
                }
            },
        )];

        let mut shell = AppShell {
            navigator,
            runtime: Arc::new(Mutex::new(Runtime::default())),
            server_online: false,
            server_error: None,
            receivers: Vec::new(),
            connecting_id: None,
            pairing_target: None,
            pairing_error: None,
            pair_code_field,
            server_mic_enabled: false,
            max_fps: 60,
            max_fps_choice,
            add_ip_field,
            monitors: Vec::new(),
            client_running: false,
            client_mic_enabled: true,
            prefer_pcm: false,
            server_ip_field,
            pairing_code: None,
            client_status_line: None,
            checks: Vec::new(),
            _subscriptions: subs,
        };

        shell.refresh_diagnostics(window, cx);
        shell.refresh_monitors(window, cx);
        shell.refresh_receivers(window, cx);
        shell.start_poller(window, cx);
        shell
    }

    fn start_poller(&self, window: &mut Window, cx: &mut Context<Self>) {
        let runtime = self.runtime.clone();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(3)).await;
                let res = cx
                    .background_executor()
                    .spawn(async move { luch::list_receivers() })
                    .await;
                let (client_running, server_mic_running, pairing, status_line) = {
                    let mut rt = runtime.lock().unwrap();
                    let cr = rt.client_running();
                    let sm = rt.server_mic_running();
                    let code = rt.pairing_code.lock().ok().and_then(|g| g.clone());
                    let st = rt.client_status_line.lock().ok().and_then(|g| g.clone());
                    (cr, sm, code, st)
                };
                let alive = this.update(cx, |shell, cx| {
                    match res {
                        Ok(list) => {
                            shell.server_online = true;
                            shell.server_error = None;
                            shell.receivers = list;
                        }
                        Err(e) => {
                            shell.server_online = false;
                            shell.server_error = Some(e);
                            shell.receivers.clear();
                        }
                    }
                    shell.client_running = client_running;
                    shell.server_mic_enabled = server_mic_running;
                    shell.pairing_code = pairing;
                    shell.client_status_line = status_line;
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn refresh_diagnostics(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let checks = cx
                .background_executor()
                .spawn(async move { run_diagnostics() })
                .await;
            let _ = this.update(cx, |shell, cx| {
                shell.checks = checks;
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh_monitors(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let mons = cx
                .background_executor()
                .spawn(async move { detect_local_monitors() })
                .await;
            let _ = this.update(cx, |shell, cx| {
                shell.monitors = mons;
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh_receivers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let _ = luch::refresh();
                    luch::list_receivers()
                })
                .await;
            let _ = this.update(cx, |shell, cx| {
                match res {
                    Ok(list) => {
                        shell.server_online = true;
                        shell.server_error = None;
                        shell.receivers = list;
                    }
                    Err(e) => {
                        shell.server_online = false;
                        shell.server_error = Some(e);
                        shell.receivers.clear();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn start_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let runtime = self.runtime.clone();
        let max_fps = self.max_fps;
        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let mut rt = runtime.lock().unwrap();
                    rt.ensure_luchd(max_fps)?;
                    let _ = rt.start_server_mic(MIC_PORT);
                    Ok::<_, String>(())
                })
                .await;
            cx.background_executor()
                .timer(Duration::from_millis(800))
                .await;
            let _ = this.update_in(cx, |shell, window, cx| match res {
                Ok(()) => {
                    shell.server_mic_enabled = true;
                    Notice::new("Сервер запущен (luchd + виртуальный микрофон)").push(window, cx);
                    shell.refresh_receivers(window, cx);
                }
                Err(e) => {
                    Notice::error(e).push(window, cx);
                }
            });
        })
        .detach();
    }

    fn stop_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let runtime = self.runtime.clone();
        let active_ids: Vec<String> = self
            .receivers
            .iter()
            .filter(|r| r.mirroring)
            .map(|r| r.id.clone())
            .collect();
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .spawn(async move {
                    for id in active_ids {
                        let _ = luch::stop_mirror(&id);
                    }
                    let mut rt = runtime.lock().unwrap();
                    rt.stop_server_mic();
                    rt.stop_luchd();
                })
                .await;
            let _ = this.update_in(cx, |shell, window, cx| {
                shell.server_mic_enabled = false;
                Notice::new("Все трансляции и микрофон остановлены").push(window, cx);
                shell.refresh_receivers(window, cx);
            });
        })
        .detach();
    }

    fn toggle_mirror(
        &mut self,
        id: String,
        name: String,
        currently_mirroring: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.connecting_id = Some(id.clone());
        cx.notify();
        Notice::new(if currently_mirroring {
            format!("Отключаю {name}…")
        } else {
            format!("Подключаюсь к {name}…")
        })
        .push(window, cx);

        cx.spawn_in(window, async move |this, cx| {
            let bg_id = id.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    if currently_mirroring {
                        luch::stop_mirror(&bg_id)
                    } else {
                        luch::start_virtual_mirror(&bg_id)
                    }
                })
                .await;
            let _ = this.update_in(cx, |shell, window, cx| {
                shell.connecting_id = None;
                match res {
                    Ok(()) => {
                        let msg = if currently_mirroring {
                            format!("Отключён: {name}")
                        } else {
                            format!("Виртуальный монитор запущен → {name}")
                        };
                        Notice::new(msg).push(window, cx);
                    }
                    Err(e) => {
                        if e.contains("asks for pairing")
                            || e.contains("luchctl pair")
                            || e.contains("luchctl forget")
                        {
                            shell.pairing_target = Some((id.clone(), name.clone()));
                            shell.pairing_error = Some(e.clone());
                            Notice::new(format!(
                                "{name} требует спаривание — введите 6-значный код или нажмите «Сбросить пару»"
                            ))
                            .push(window, cx);
                        } else {
                            Notice::error(e).push(window, cx);
                        }
                    }
                }
                shell.refresh_receivers(window, cx);
            });
        })
        .detach();
    }

    fn submit_pair_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, name)) = self.pairing_target.clone() else {
            return;
        };
        let digits: String = self
            .pair_code_field
            .read(cx)
            .value(cx)
            .chars()
            .filter(|c| c.is_ascii_digit())
            .collect();
        if digits.len() != 6 {
            Notice::error("Введите ровно 6 цифр кода спаривания").push(window, cx);
            return;
        }
        self.connecting_id = Some(id.clone());
        cx.notify();
        let pair_id = id.clone();
        let pair_name = name.clone();
        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    luch::pair(&pair_id, &digits)?;
                    luch::start_virtual_mirror(&pair_id)
                })
                .await;
            let _ = this.update_in(cx, |shell, window, cx| {
                shell.connecting_id = None;
                match res {
                    Ok(()) => {
                        shell.pairing_target = None;
                        shell.pairing_error = None;
                        Notice::new(format!(
                            "Спарено! Виртуальный монитор запущен → {pair_name}"
                        ))
                        .push(window, cx);
                    }
                    Err(e) => {
                        shell.pairing_error = Some(e.clone());
                        Notice::error(e).push(window, cx);
                    }
                }
                shell.refresh_receivers(window, cx);
            });
        })
        .detach();
    }

    fn forget_and_repair(&mut self, id: String, name: String, window: &mut Window, cx: &mut Context<Self>) {
        self.connecting_id = Some(id.clone());
        self.pairing_error = None;
        cx.notify();
        let bg_id = id.clone();
        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    luch::cancel_pair(&bg_id);
                    let _ = luch::forget(&bg_id);
                    luch::start_virtual_mirror(&bg_id)
                })
                .await;
            let _ = this.update_in(cx, |shell, window, cx| {
                shell.connecting_id = None;
                match res {
                    Ok(()) => {
                        shell.pairing_target = None;
                        Notice::new(format!("Подключено → {name}")).push(window, cx);
                    }
                    Err(e) => {
                        shell.pairing_target = Some((id.clone(), name.clone()));
                        shell.pairing_error = Some(e.clone());
                        Notice::new("Пара сброшена — введите новый 6-значный код с клиента")
                            .push(window, cx);
                    }
                }
                shell.refresh_receivers(window, cx);
            });
        })
        .detach();
    }

    fn add_receiver_by_ip(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let addr = self.add_ip_field.read(cx).value(cx).trim().to_string();
        if addr.is_empty() {
            Notice::error("Введите IP-адрес клиента").push(window, cx);
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { luch::add_receiver(&addr) })
                .await;
            let _ = this.update_in(cx, |shell, window, cx| {
                match res {
                    Ok(_) => Notice::new("Клиент добавлен").push(window, cx),
                    Err(e) => Notice::error(e).push(window, cx),
                }
                shell.refresh_receivers(window, cx);
            });
        })
        .detach();
    }

    fn start_client(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let runtime = self.runtime.clone();
        let monitors = self.monitors.clone();
        let server_ip = self.server_ip_field.read(cx).value(cx).to_string();
        let send_mic = self.client_mic_enabled;
        let prefer_pcm = self.prefer_pcm;

        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let mut rt = runtime.lock().unwrap();
                    rt.start_client(&monitors, &server_ip, send_mic, prefer_pcm, MIC_PORT)
                })
                .await;
            let _ = this.update_in(cx, |shell, window, cx| match res {
                Ok(n) => {
                    shell.client_running = true;
                    Notice::new(format!("Запущено приёмников: {n}")).push(window, cx);
                    cx.notify();
                }
                Err(e) => Notice::error(e).push(window, cx),
            });
        })
        .detach();
    }

    fn stop_client(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let runtime = self.runtime.clone();
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .spawn(async move {
                    runtime.lock().unwrap().stop_client();
                })
                .await;
            let _ = this.update_in(cx, |shell, window, cx| {
                shell.client_running = false;
                shell.pairing_code = None;
                Notice::new("Клиент остановлен").push(window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn render_page(
        &mut self,
        route: &AppRoute,
        _page: Page,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match route {
            AppRoute::Server => self.render_server(window, cx),
            AppRoute::Client => self.render_client(window, cx),
            AppRoute::Diagnostics => self.render_diagnostics(window, cx),
        }
    }

    fn render_server(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let env = Env::of(window, cx);
        let this = cx.entity();
        let active_count = self.receivers.iter().filter(|r| r.mirroring).count();

        let banner = if self.server_online {
            let text = if active_count > 0 {
                format!(
                    "Сервер активен · виртуальных мониторов: {active_count} · микрофон {}",
                    if self.server_mic_enabled {
                        "вкл (UDP 47900)"
                    } else {
                        "выкл"
                    }
                )
            } else {
                format!(
                    "luchd запущен · найдено клиентов: {} · микрофон {}",
                    self.receivers.len(),
                    if self.server_mic_enabled { "вкл" } else { "выкл" }
                )
            };
            Banner::new("srv-banner", text)
                .tone(Tone::Success)
                .icon(Lucide::Radio)
        } else {
            Banner::new(
                "srv-banner",
                "luchd не запущен — нажмите «Запустить сервер»",
            )
            .tone(Tone::Warning)
            .icon(IconName::TriangleAlert)
        };

        let mut rows: Vec<ListRow> = Vec::new();
        for rec in &self.receivers {
            let id = rec.id.clone();
            let name = rec.name.clone();
            let mirroring = rec.mirroring;
            let entity = this.clone();
            let mut pills = Vec::new();
            if mirroring {
                pills.push(Pill::new("Стрим", Tone::Success.color(cx)));
            } else if rec.connected {
                pills.push(Pill::new("Подключён", Tone::Info.color(cx)));
            } else {
                pills.push(Pill::new("Готов", cx.colors().text.opacity(0.6)));
            }
            if !rec.virtual_output.is_empty() {
                pills.push(Pill::new(
                    rec.virtual_output.clone(),
                    cx.colors().accent,
                ));
            }
            if !rec.model.is_empty() {
                pills.push(Pill::new(
                    rec.model.clone(),
                    cx.colors().text.opacity(0.55),
                ));
            }

            let is_busy = self.connecting_id.as_deref() == Some(rec.id.as_str());
            let btn_cmd = if is_busy {
                Command::new(
                    SharedString::from(format!("busy-{}", rec.id)),
                    "Подключение…",
                )
                .disabled(true)
            } else if mirroring {
                Command::new(SharedString::from(format!("stop-{}", rec.id)), "Стоп")
                    .icon(Lucide::Square)
                    .destructive()
                    .on_trigger(move |window, cx| {
                        entity.update(cx, |s, cx| {
                            s.toggle_mirror(id.clone(), name.clone(), true, window, cx)
                        });
                    })
            } else {
                Command::new(
                    SharedString::from(format!("start-{}", rec.id)),
                    "Подключить",
                )
                .icon(Lucide::Monitor)
                .primary()
                .on_trigger(move |window, cx| {
                    entity.update(cx, |s, cx| {
                        s.toggle_mirror(id.clone(), name.clone(), false, window, cx)
                    });
                })
            };

            let mut row = ListRow::new(
                SharedString::from(format!("rec-{}", rec.id)),
                rec.name.clone(),
            )
            .leading(Icon::new(Lucide::Monitor))
            .subtitle(format!("{}:{}", rec.addr, rec.port))
            .pills(pills)
            .trailing(btn_cmd.button(env, cx).small());

            if is_busy {
                row = row.signal(Some(Signal::Busy));
            }

            if let Some(stats) = &rec.stats_summary {
                row = row.supporting(stats.clone());
            }
            rows.push(row);
        }

        let clients_block: AnyElement = if rows.is_empty() {
            let start_entity = this.clone();
            div()
                .h(rems(13.))
                .child(
                    Empty::new(Lucide::Monitor, "Клиенты в сети не найдены")
                        .body("Запустите Wireless Monitor в режиме «Клиент» на втором ПК или добавьте его по IP ниже.")
                        .action(
                            Command::new("empty-start-srv", "Запустить сервер")
                                .primary()
                                .icon(Lucide::Play)
                                .on_trigger(move |window, cx| {
                                    start_entity.update(cx, |s, cx| s.start_server(window, cx));
                                }),
                        ),
                )
                .into_any_element()
        } else {
            Collection::new("server-clients")
                .section(SectionHeader::new("Клиенты в локальной сети"), rows)
                .into_any_element()
        };

        let mic_entity = this.clone();
        let add_entity = this.clone();
        let copy_niri_entity = this.clone();
        let add_btn = Command::new("add-ip-btn", "Добавить")
            .icon(IconName::Plus)
            .on_trigger(move |window, cx| {
                add_entity.update(cx, |s, cx| s.add_receiver_by_ip(window, cx));
            })
            .button(env, cx);
        let copy_niri_btn = Command::new("copy-niri-cfg-btn", "Копировать niri config.kdl")
            .icon(Lucide::Copy)
            .on_trigger(move |window, cx| {
                copy_niri_entity.update(cx, |s, cx| {
                    let snippet = luch::build_niri_config_snippet(&s.receivers);
                    cx.write_to_clipboard(ClipboardItem::new_string(snippet));
                    Notice::new(
                        "Сниппет для ~/.config/niri/config.kdl скопирован (имена: ~/.config/luch/virtual-outputs.json)",
                    )
                    .push(window, cx);
                });
            })
            .button(env, cx);

        let settings_card = fiber::prim::surface(Surface::Card, cx)
            .p_4()
            .gap_3()
            .child(SectionHeader::new("Настройки сервера"))
            .child(
                Toggle::new(
                    "srv-mic-toggle",
                    "Виртуальный микрофон (PipeWire RTP, UDP 47900)",
                    self.server_mic_enabled,
                )
                .description("Создаёт источник «Wireless Monitor Microphone» для приёма микрофона клиента")
                .immediate(true)
                .on_change(move |on, window, cx| {
                    mic_entity.update(cx, |shell, cx| {
                        let res = {
                            let mut rt = shell.runtime.lock().unwrap();
                            if on {
                                rt.start_server_mic(MIC_PORT)
                            } else {
                                rt.stop_server_mic();
                                Ok(())
                            }
                        };
                        match res {
                            Ok(()) => {
                                shell.server_mic_enabled = on;
                                cx.notify();
                            }
                            Err(e) => Notice::error(e).push(window, cx),
                        }
                    });
                }),
            )
            .child(Choice::new(&self.max_fps_choice).label("Макс. частота виртуальных мониторов"))
            .child(
                h_flex()
                    .gap_2()
                    .items_end()
                    .child(div().flex_1().child(TextField::new(&self.add_ip_field).label("Добавить клиента вручную")))
                    .child(add_btn),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.colors().text.opacity(0.65))
                            .child("Имена выходов сохраняются в ~/.config/luch/virtual-outputs.json"),
                    )
                    .child(copy_niri_btn),
            );

        let pairing_card: Option<AnyElement> = self.pairing_target.as_ref().map(|(pid, pname)| {
            let submit_e = this.clone();
            let forget_e = this.clone();
            let cancel_e = this.clone();
            let pid_forget = pid.clone();
            let pname_forget = pname.clone();
            let pid_cancel = pid.clone();

            let submit_btn = Command::new("pair-submit-btn", "Спарить и подключить")
                .icon(Lucide::KeyRound)
                .primary()
                .on_trigger(move |window, cx| {
                    submit_e.update(cx, |s, cx| s.submit_pair_code(window, cx));
                })
                .button(env, cx);
            let forget_btn = Command::new("pair-forget-btn", "Сбросить пару")
                .icon(Lucide::RefreshCw)
                .on_trigger(move |window, cx| {
                    forget_e.update(cx, |s, cx| {
                        s.forget_and_repair(pid_forget.clone(), pname_forget.clone(), window, cx)
                    });
                })
                .button(env, cx)
                .ghost();
            let cancel_btn = Command::new("pair-cancel-btn", "Отмена")
                .on_trigger(move |_, cx| {
                    let cancel_id = pid_cancel.clone();
                    cx.background_executor()
                        .spawn(async move { luch::cancel_pair(&cancel_id) })
                        .detach();
                    cancel_e.update(cx, |s, cx| {
                        s.pairing_target = None;
                        s.pairing_error = None;
                        cx.notify();
                    });
                })
                .button(env, cx)
                .ghost();

            let err_banner = self.pairing_error.as_ref().map(|err| {
                Banner::new("pair-err-banner", err.clone())
                    .tone(Tone::Warning)
                    .icon(IconName::TriangleAlert)
            });

            fiber::prim::surface(Surface::Elevated, cx)
                .p_4()
                .gap_3()
                .child(SectionHeader::new(format!("Спаривание с {pname}")))
                .children(err_banner)
                .child(
                    h_flex()
                        .gap_2()
                        .items_end()
                        .child(
                            div()
                                .flex_1()
                                .child(TextField::new(&self.pair_code_field).label("6-значный код")),
                        )
                        .child(submit_btn)
                        .child(forget_btn)
                        .child(cancel_btn),
                )
                .into_any_element()
        });

        let content = v_flex()
            .gap_4()
            .p_4()
            .children(pairing_card)
            .child(clients_block)
            .child(settings_card);

        let start_cmd_entity = this.clone();
        let stop_cmd_entity = this.clone();
        let refresh_cmd_entity = this.clone();

        Screen::new("server-screen", "Режим сервера")
            .subtitle("niri / biri виртуальные мониторы + ввод uinput + приём микрофона")
            .root(true)
            .banner(Some(banner))
            .command(
                Command::new("srv-start", "Запустить сервер")
                    .icon(Lucide::Play)
                    .primary()
                    .on_trigger(move |window, cx| {
                        start_cmd_entity.update(cx, |s, cx| s.start_server(window, cx));
                    }),
            )
            .command(
                Command::new("srv-stop", "Стоп")
                    .icon(Lucide::Square)
                    .destructive()
                    .on_trigger(move |window, cx| {
                        stop_cmd_entity.update(cx, |s, cx| s.stop_server(window, cx));
                    }),
            )
            .command(
                Command::new("srv-refresh", "Обновить")
                    .icon(Lucide::RefreshCw)
                    .on_trigger(move |window, cx| {
                        refresh_cmd_entity.update(cx, |s, cx| s.refresh_receivers(window, cx));
                    }),
            )
            .content(content)
            .into_any_element()
    }

    fn render_client(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.entity();

        let banner = if let Some(code) = &self.pairing_code {
            Banner::new("cli-pair", format!("Код спаривания: {code}"))
                .tone(Tone::Info)
                .icon(Lucide::KeyRound)
        } else if self.client_running {
            let msg = match &self.client_status_line {
                Some(line) if line.contains("decodes nothing") => {
                    format!("Клиент запущен, но декодеры не найдены: {line}")
                }
                Some(line) => format!("Клиент активен · {line}"),
                None => "Клиент активен — мониторы объявлены в сети, можно подключаться с сервера".into(),
            };
            let tone = if msg.contains("decodes nothing") {
                Tone::Danger
            } else {
                Tone::Success
            };
            Banner::new("cli-running", msg)
                .tone(tone)
                .icon(Lucide::Radio)
        } else {
            Banner::new(
                "cli-idle",
                "Выберите мониторы и нажмите «Запустить клиент»",
            )
            .tone(Tone::Info)
            .icon(Lucide::Monitor)
        };

        let mut mon_rows = Vec::new();
        for (idx, mon) in self.monitors.iter().enumerate() {
            let toggle_entity = this.clone();
            let audio_entity = this.clone();
            let env = Env::of(window, cx);
            let mut pills = vec![Pill::new(mon.mode_string(), cx.colors().accent)];
            if mon.audio_sink {
                pills.push(Pill::new("Звук", Tone::Success.color(cx)));
            }

            let audio_btn = Command::new(
                SharedString::from(format!("audio-{}", mon.name)),
                if mon.audio_sink { "Звук здесь" } else { "Сделать звуковым" },
            )
            .icon(if mon.audio_sink {
                Lucide::Volume2
            } else {
                Lucide::VolumeX
            })
            .on_trigger(move |_, cx| {
                audio_entity.update(cx, |shell, cx| {
                    for (i, m) in shell.monitors.iter_mut().enumerate() {
                        m.audio_sink = i == idx;
                    }
                    cx.notify();
                });
            })
            .button(env, cx)
            .small()
            .ghost();

            let mon_toggle = Toggle::new(
                SharedString::from(format!("mon-en-{}", mon.name)),
                "",
                mon.enabled,
            )
            .immediate(true)
            .on_change(move |on, _, cx| {
                toggle_entity.update(cx, |shell, cx| {
                    if let Some(m) = shell.monitors.get_mut(idx) {
                        m.enabled = on;
                        cx.notify();
                    }
                });
            });

            mon_rows.push(
                ListRow::new(
                    SharedString::from(format!("mon-{}", mon.name)),
                    format!("{} ({})", mon.receiver_name(), mon.name),
                )
                .leading(Icon::new(Lucide::Monitor))
                .subtitle(if mon.enabled {
                    "Будет запущен отдельный luch-recv (--window native)"
                } else {
                    "Отключён"
                })
                .pills(pills)
                .trailing(h_flex().gap_2().items_center().child(audio_btn).child(mon_toggle)),
            );
        }

        let mic_entity = this.clone();
        let pcm_entity = this.clone();
        let audio_card = fiber::prim::surface(Surface::Card, cx)
            .p_4()
            .gap_3()
            .child(SectionHeader::new("Звук и микрофон"))
            .child(
                Toggle::new(
                    "cli-mic-toggle",
                    "Отправлять микрофон на сервер (PipeWire RTP)",
                    self.client_mic_enabled,
                )
                .description("Стримит микрофон по умолчанию на UDP-порт 47900 сервера")
                .immediate(true)
                .on_change(move |on, _, cx| {
                    mic_entity.update(cx, |s, cx| {
                        s.client_mic_enabled = on;
                        cx.notify();
                    });
                }),
            )
            .child(TextField::new(&self.server_ip_field).label("IP-адрес сервера (для микрофона)"))
            .child(
                Toggle::new(
                    "cli-pcm-toggle",
                    "Несжатый звук PCM (--prefer-pcm)",
                    self.prefer_pcm,
                )
                .description("Минимальная задержка в локальной сети (~1.5 Мбит/с вместо Opus)")
                .immediate(true)
                .on_change(move |on, _, cx| {
                    pcm_entity.update(cx, |s, cx| {
                        s.prefer_pcm = on;
                        cx.notify();
                    });
                }),
            );

        let content = v_flex()
            .gap_4()
            .p_4()
            .child(
                Collection::new("client-monitors")
                    .section(SectionHeader::new("Локальные мониторы"), mon_rows),
            )
            .child(audio_card);

        let start_e = this.clone();
        let stop_e = this.clone();
        let ref_e = this.clone();

        let primary_cli_cmd = if self.client_running {
            Command::new("cli-stop-primary", "Остановить клиент")
                .icon(Lucide::Square)
                .primary()
                .on_trigger(move |window, cx| {
                    stop_e.update(cx, |s, cx| s.stop_client(window, cx));
                })
        } else {
            Command::new("cli-start", "Запустить клиент")
                .icon(Lucide::Play)
                .primary()
                .on_trigger(move |window, cx| {
                    start_e.update(cx, |s, cx| s.start_client(window, cx));
                })
        };

        Screen::new("client-screen", "Режим клиента")
            .subtitle("Отдать мониторы, динамики, микрофон и клавомышь серверу")
            .root(true)
            .banner(Some(banner))
            .command(primary_cli_cmd)
            .command(
                Command::new("cli-refresh", "Обновить мониторы")
                    .icon(Lucide::RefreshCw)
                    .on_trigger(move |window, cx| {
                        ref_e.update(cx, |s, cx| s.refresh_monitors(window, cx));
                    }),
            )
            .content(content)
            .into_any_element()
    }

    fn render_diagnostics(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let env = Env::of(window, cx);
        let this = cx.entity();

        let errors = self
            .checks
            .iter()
            .filter(|c| c.status == CheckStatus::Error)
            .count();
        let warns = self
            .checks
            .iter()
            .filter(|c| c.status == CheckStatus::Warn)
            .count();

        let banner = if errors > 0 {
            Banner::new(
                "diag-banner",
                format!("Найдено проблем: {errors}, предупреждений: {warns}"),
            )
            .tone(Tone::Danger)
            .icon(IconName::CircleX)
        } else if warns > 0 {
            Banner::new(
                "diag-banner",
                format!("Система готова с предупреждениями ({warns})"),
            )
            .tone(Tone::Warning)
            .icon(IconName::TriangleAlert)
        } else {
            Banner::new("diag-banner", "Все проверки пройдены — система готова")
                .tone(Tone::Success)
                .icon(Lucide::Check)
        };

        let make_rows = |group: CheckGroup| -> Vec<ListRow> {
            self.checks
                .iter()
                .filter(|c| c.group == group)
                .map(|c| {
                    let (label, color, icon) = match c.status {
                        CheckStatus::Ok => ("OK", Tone::Success.color(cx), Lucide::Check),
                        CheckStatus::Warn => ("Внимание", Tone::Warning.color(cx), Lucide::TriangleAlert),
                        CheckStatus::Error => ("Ошибка", Tone::Danger.color(cx), Lucide::CircleX),
                    };
                    let mut row = ListRow::new(
                        SharedString::from(c.id.clone()),
                        c.title.clone(),
                    )
                    .leading(Icon::new(icon))
                    .subtitle(c.detail.clone())
                    .pills([Pill::new(label, color)]);

                    if let Some(fix) = &c.fix {
                        let fix_cmd = fix.clone();
                        let btn = Command::new(
                            SharedString::from(format!("fix-{}", c.id)),
                            "Копировать fix",
                        )
                        .icon(Lucide::Copy)
                        .on_trigger(move |window, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(fix_cmd.clone()));
                            Notice::new("Команда скопирована в буфер обмена").push(window, cx);
                        })
                        .button(env, cx)
                        .small()
                        .ghost();
                        row = row.trailing(btn);
                    }
                    row
                })
                .collect()
        };

        let content = v_flex().p_4().child(
            Collection::new("diag-list")
                .section(SectionHeader::new("Сервер"), make_rows(CheckGroup::Server))
                .section(SectionHeader::new("Клиент"), make_rows(CheckGroup::Client)),
        );

        let ref_e = this.clone();
        Screen::new("diag-screen", "Диагностика системы")
            .subtitle("Проверка biri, uinput, PipeWire RTP, GStreamer и бинарников Luch")
            .root(true)
            .banner(Some(banner))
            .command(
                Command::new("diag-refresh", "Перепроверить")
                    .icon(Lucide::RefreshCw)
                    .primary()
                    .on_trigger(move |window, cx| {
                        ref_e.update(cx, |s, cx| s.refresh_diagnostics(window, cx));
                    }),
            )
            .content(content)
            .into_any_element()
    }
}

impl Render for AppShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current: SharedString = match self.navigator.read(cx).stack().first() {
            Some(AppRoute::Client) => "client",
            Some(AppRoute::Diagnostics) => "diagnostics",
            _ => "server",
        }
        .into();

        let issue_count = self
            .checks
            .iter()
            .filter(|c| c.status != CheckStatus::Ok)
            .count();
        let active_clients = self.receivers.len();

        let this = cx.entity();
        let navigator = self.navigator.clone();

        let mut srv_dest = Destination::new("server", "Сервер", Lucide::Server);
        if active_clients > 0 {
            srv_dest = srv_dest.count(active_clients, false);
        }
        let cli_dest = Destination::new("client", "Клиент", Lucide::Monitor);
        let mut diag_dest = Destination::new("diagnostics", "Диагностика", Lucide::Stethoscope);
        if issue_count > 0 {
            diag_dest = diag_dest.count(issue_count, true);
        }

        let destinations = Destinations::new("wm-sections", current)
            .destination(srv_dest)
            .destination(cli_dest)
            .destination(diag_dest)
            .on_select(move |key, _, cx| {
                let route = match key.as_ref() {
                    "client" => AppRoute::Client,
                    "diagnostics" => AppRoute::Diagnostics,
                    _ => AppRoute::Server,
                };
                navigator.update(cx, |nav, cx| nav.replace_root(route, cx));
            });

        let bar = destinations.bar(window, cx);
        let pages = Navigator::new("wm-pages", &self.navigator, move |route, page, window, cx| {
            this.update(cx, |shell, cx| shell.render_page(route, page, window, cx))
        })
        .bar(bar);

        AppFrame::new("Wireless Monitor")
            .edge_to_edge(true)
            .child(destinations.content(pages))
    }
}

fn main() {
    let input = match std::env::var("WM_INPUT").as_deref() {
        Ok("touch") => InputMode::Touch,
        _ => InputMode::Pointer,
    };
    gpui_kit::application()
        .with_assets(fiber::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            gpui_adaptive_colors::init(Options::new(Color::from_u32(0x0b57d0)), cx);
            gpui_android_glue::init(cx);
            fiber::init(input, cx);

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(980.), px(700.)),
                    cx,
                ))),
                ..TitleBar::window_options()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| AppShell::new(window, cx))
            })
            .expect("failed to open Wireless Monitor window");
        });
}
