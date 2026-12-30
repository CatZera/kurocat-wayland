//! Integration tests for `kurocat-panel` Unix domain socket IPC and headless UI widget construction.

use std::fs;
use std::os::unix::net::UnixListener as StdUnixListener;
use std::time::{Duration, Instant};

use kurocat_core::animation::PetExpression;
use kurocat_core::ipc::{
    ConnectedOutput, DaemonSnapshot, OverlayMode, PanelCommand, PendingFriendRequest,
    VisitConnectionState, VisitFriendSummary, VisitSessionPhase, VisitStatusSummary,
};
use kurocat_core::state::{CompanionProp, GuestDockMode};
use kurocat_panel::{
    render_panel, DoorPolicy, IpcError, PanelIpcClient, PanelIpcEvent, PanelIpcServer,
    PanelMessage, PanelModel, PanelTab, PanelThemeMode, PanelToDaemon,
};
use tempfile::tempdir;

#[tokio::test]
async fn bidirectional_unix_socket_snapshot_push_command_delivery_and_disconnect() {
    let dir = tempdir().expect("create temp runtime dir");
    let sock_path = dir.path().join("kurocat-wayland.sock");

    let mut initial = DaemonSnapshot {
        visit: VisitStatusSummary {
            my_uid: "KC-7K9M3P2".to_string(),
            my_nick: "三花".to_string(),
            connection: VisitConnectionState::Online,
            online_count: 88,
            rtt_ms: Some(19),
            ..Default::default()
        },
        ..Default::default()
    };
    initial.settings.cat_breed = "calico".to_string();
    initial.settings.x = Some(640);
    initial.settings.y = Some(480);

    let mut server = PanelIpcServer::bind_at(&sock_path, initial.clone()).expect("bind IPC server");
    assert!(sock_path.exists());

    // Client 1 connects and immediately receives the initial DaemonSnapshot
    let mut client1 = PanelIpcClient::connect_at_async(&sock_path)
        .await
        .expect("connect client1");
    let welcome = tokio::time::timeout(Duration::from_secs(2), client1.recv())
        .await
        .expect("welcome timeout")
        .expect("welcome event");
    assert_eq!(welcome, PanelIpcEvent::Snapshot(Box::new(initial.clone())));
    assert_eq!(server.connected_clients(), 1);

    // Client 2 also connects to verify multi-client broadcast & disconnect
    let mut client2 = PanelIpcClient::connect_at_async(&sock_path)
        .await
        .expect("connect client2");
    let welcome2 = tokio::time::timeout(Duration::from_secs(2), client2.recv())
        .await
        .expect("welcome2 timeout")
        .expect("welcome2 event");
    assert_eq!(welcome2, PanelIpcEvent::Snapshot(Box::new(initial)));

    // Client 1 sends resize + pin back-to-back, breed change, reset position, door policy, and chat
    client1
        .send(PanelToDaemon::PanelResized {
            width: 480.0,
            height: 700.0,
        })
        .expect("send resize");
    client1
        .send(PanelToDaemon::SetPinned(true))
        .expect("send pin");
    client1
        .send_command(PanelCommand::SetBreed {
            breed: "ragdoll".to_string(),
        })
        .expect("send breed");
    client1
        .send_command(PanelCommand::SetOutputAffinity {
            display_id: Some("DP-2".to_string()),
        })
        .expect("send output affinity");
    client1
        .send_command(PanelCommand::SetNiriAwarenessConfig {
            hide_on_overview: false,
            hide_app_ids: vec!["mpv".to_string(), "obs".to_string()],
        })
        .expect("send niri awareness config");
    client1
        .send(PanelToDaemon::ResetPosition)
        .expect("send reset position");
    client1
        .send(PanelToDaemon::SetDoorPolicy(DoorPolicy::Open))
        .expect("send door policy");
    client1
        .send(PanelToDaemon::send_chat("晚上好，来一起摸鱼！"))
        .expect("send chat");

    // Verify server yields converted PanelCommands in exact FIFO order
    let cmd1 = tokio::time::timeout(Duration::from_secs(2), server.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        cmd1,
        PanelCommand::SetMenuGeometry {
            width: Some(480.0),
            height: Some(700.0),
            pinned: false,
        }
    );

    let cmd2 = tokio::time::timeout(Duration::from_secs(2), server.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        cmd2,
        PanelCommand::SetMenuGeometry {
            width: Some(480.0),
            height: Some(700.0),
            pinned: true,
        }
    );

    let cmd3 = tokio::time::timeout(Duration::from_secs(2), server.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        cmd3,
        PanelCommand::SetBreed {
            breed: "ragdoll".to_string()
        }
    );

    let cmd_affinity = tokio::time::timeout(Duration::from_secs(2), server.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        cmd_affinity,
        PanelCommand::SetOutputAffinity {
            display_id: Some("DP-2".to_string()),
        }
    );

    let cmd_niri = tokio::time::timeout(Duration::from_secs(2), server.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        cmd_niri,
        PanelCommand::SetNiriAwarenessConfig {
            hide_on_overview: false,
            hide_app_ids: vec!["mpv".to_string(), "obs".to_string()],
        }
    );

    let cmd4 = tokio::time::timeout(Duration::from_secs(2), server.recv())
        .await
        .unwrap()
        .unwrap();
    match cmd4 {
        PanelCommand::UpdateSettings { settings } => {
            assert_eq!(settings.x, None);
            assert_eq!(settings.y, None);
            assert_eq!(
                settings.display_id.as_deref(),
                Some("DP-2"),
                "back-to-back ResetPosition must preserve optimistic displayId mutation"
            );
            assert!(
                !settings.hide_on_niri_overview(),
                "back-to-back ResetPosition must preserve optimistic hideOnNiriOverview mutation"
            );
            assert_eq!(
                settings.niri_hide_app_ids(),
                vec!["mpv", "obs"],
                "back-to-back ResetPosition must preserve optimistic niriHideAppIds mutation"
            );
        }
        other => panic!("expected UpdateSettings for ResetPosition, got {other:?}"),
    }

    let cmd5 = tokio::time::timeout(Duration::from_secs(2), server.recv())
        .await
        .unwrap()
        .unwrap();
    match cmd5 {
        PanelCommand::UpdateSettings { settings } => {
            assert_eq!(DoorPolicy::from_settings(&settings), DoorPolicy::Open);
        }
        other => panic!("expected UpdateSettings for SetDoorPolicy, got {other:?}"),
    }

    let cmd6 = tokio::time::timeout(Duration::from_secs(2), server.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        cmd6,
        PanelCommand::VisitSendChat {
            text: "晚上好，来一起摸鱼！".to_string()
        }
    );

    // Server broadcasts updated DaemonSnapshot -> both clients receive it
    let mut updated = server.latest_snapshot();
    updated.settings.cat_breed = "ragdoll".to_string();
    updated.visit.phase = VisitSessionPhase::Visiting;
    updated.visit.active_guest_uid = Some("KC-9P4Q2W8".to_string());
    updated.visit.active_guest_nick = Some("糯米".to_string());
    updated.visit.dock_mode = GuestDockMode::Stack;
    server.broadcast_snapshot(updated.clone());

    let ev1 = tokio::time::timeout(Duration::from_secs(2), client1.recv())
        .await
        .unwrap()
        .unwrap();
    let ev2 = tokio::time::timeout(Duration::from_secs(2), client2.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ev1, PanelIpcEvent::Snapshot(Box::new(updated.clone())));
    assert_eq!(ev2, PanelIpcEvent::Snapshot(Box::new(updated)));

    // Client 1 disconnects; server drops client count cleanly
    client1.disconnect();
    let wait_deadline = Instant::now() + Duration::from_secs(2);
    while server.connected_clients() > 1 && Instant::now() < wait_deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(server.connected_clients(), 1);

    // Server shuts down -> remaining client2 receives Disconnected and socket file is removed
    server.shutdown();
    assert!(!sock_path.exists());

    let disconnect_ev = tokio::time::timeout(Duration::from_secs(2), client2.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(disconnect_ev, PanelIpcEvent::Disconnected);
    assert!(!client2.is_connected());
}

#[test]
fn synchronous_non_tokio_ipc_stale_socket_cleanup_and_active_daemon_guard() {
    let dir = tempdir().expect("create temp dir");

    // 1. Refuses to delete a regular non-socket file
    let regular_file = dir.path().join("not-a-socket.sock");
    fs::write(&regular_file, b"important user data").unwrap();
    let err = PanelIpcServer::bind_at(&regular_file, DaemonSnapshot::default())
        .err()
        .expect("must reject regular file");
    assert!(matches!(err, IpcError::NotASocket(_)));
    assert_eq!(fs::read(&regular_file).unwrap(), b"important user data");

    // 2. Safely removes a genuinely stale Unix domain socket left by a crashed process
    let sock_path = dir.path().join("kurocat-wayland.sock");
    {
        let _stale = StdUnixListener::bind(&sock_path).expect("create raw socket");
    }
    assert!(sock_path.exists(), "stale socket file remains on disk");

    let mut live_server = PanelIpcServer::bind_at(&sock_path, DaemonSnapshot::default())
        .expect("recover stale socket and bind");

    // 3. Refuses to clobber a currently active daemon socket
    let conflict = PanelIpcServer::bind_at(&sock_path, DaemonSnapshot::default())
        .err()
        .expect("must reject active daemon socket");
    assert!(matches!(conflict, IpcError::SocketAlreadyActive(_)));

    // 4. Synchronous client + non-blocking try_recv works outside any ambient Tokio runtime
    let mut sync_client = PanelIpcClient::connect_at(&sock_path).expect("sync connect");
    sync_client
        .send_command(PanelCommand::VisitConnect)
        .expect("sync send");

    let deadline = Instant::now() + Duration::from_secs(2);
    let mut got_welcome = false;
    let mut got_cmd = None;
    while (!got_welcome || got_cmd.is_none()) && Instant::now() < deadline {
        if let Some(PanelIpcEvent::Snapshot(_)) = sync_client.try_recv() {
            got_welcome = true;
        }
        if got_cmd.is_none() {
            got_cmd = live_server.try_recv();
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(got_welcome);
    assert_eq!(got_cmd, Some(PanelCommand::VisitConnect));

    // Broadcast close signal -> client receives CloseRequested
    live_server.broadcast_close();
    let close_deadline = Instant::now() + Duration::from_secs(2);
    let mut got_close = false;
    while Instant::now() < close_deadline {
        if let Some(PanelIpcEvent::CloseRequested) = sync_client.try_recv() {
            got_close = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(got_close);
}

#[test]
fn headless_view_renders_across_widths_tabs_and_themes_without_panicking() {
    let mut snap = DaemonSnapshot {
        overlay_mode: OverlayMode::GracefulFallback,
        global_input_active: false,
        connected_outputs: vec![ConnectedOutput {
            name: "eDP-1".to_string(),
            description: Some("Built-in".to_string()),
            logical_width: 1440,
            logical_height: 900,
            scale: 2.6667,
        }],
        active_output: Some("eDP-1".to_string()),
        visit: VisitStatusSummary {
            my_uid: "KC-7K9M3P2".to_string(),
            my_nick: "小黑猫".to_string(),
            connection: VisitConnectionState::Online,
            phase: VisitSessionPhase::Visiting,
            rtt_ms: Some(24),
            online_count: 256,
            active_guest_uid: Some("KC-9P4Q2W8".to_string()),
            active_guest_nick: Some("布偶搭子".to_string()),
            dock_mode: GuestDockMode::Beside,
            incoming_knock_from: Some(VisitFriendSummary {
                uid: "KC-3F8H2K9".to_string(),
                nick: "大橘".to_string(),
                remark: Some("饭搭子".to_string()),
                breed: Some("orange-tabby".to_string()),
                online: true,
            }),
            pending_friend_requests: vec![PendingFriendRequest {
                req_id: "req-99".to_string(),
                from_uid: "KC-2B3C4D5".to_string(),
                from_nick: "奶牛猫".to_string(),
                note: "一起敲代码呀".to_string(),
            }],
            friends: vec![
                VisitFriendSummary {
                    uid: "KC-9P4Q2W8".to_string(),
                    nick: "布偶".to_string(),
                    remark: None,
                    breed: Some("ragdoll".to_string()),
                    online: true,
                },
                VisitFriendSummary {
                    uid: "KC-5M7N8P4".to_string(),
                    nick: "暹罗".to_string(),
                    remark: Some("深夜码字".to_string()),
                    breed: Some("siamese".to_string()),
                    online: false,
                },
            ],
            notice: Some("已连接官方串门中继服务器".to_string()),
            ..Default::default()
        },
        ..Default::default()
    };
    snap.settings.display_id = Some("DP-2".to_string()); // Also exercises offline monitor badge & banner!
    snap.wardrobe
        .imported_accessories
        .push(kurocat_core::WardrobeImportedAccessory {
            id: "acc-3d-headTop-community:glb-crown-11223344".to_string(),
            source_skin_id: None,
            dimension: Some("3d".to_string()),
            slot: "headTop".to_string(),
            accessory_id: "community:glb-crown-11223344".to_string(),
            name: "测试小皇冠".to_string(),
            short_code: None,
            community_mode: Some("glb_3d".to_string()),
            has_community_spec: true,
            color: None,
            accent: None,
            transform: None,
            has_custom_image: false,
            image_hash: None,
            imported_at: 1735200000,
            extra: serde_json::Map::new(),
        });
    snap.wardrobe.equip_slot(
        kurocat_core::WardrobeSlot::HeadTop,
        Some("community:glb-crown-11223344".to_string()),
    );
    snap.wardrobe_notice = Some("已导入并佩戴：测试小皇冠".to_string());

    let mut model = PanelModel::from_snapshot(snap);
    for compositor_active in [false, true] {
        model.snapshot.compositor_awareness_active = compositor_active;
        if compositor_active {
            model
                .snapshot
                .settings
                .set_niri_hide_app_ids(vec!["mpv".to_string(), "steam_app_730".to_string()]);
            model.niri_hide_app_ids_input = "mpv, steam_app_730".to_string();
            model
                .snapshot
                .settings
                .set_keyboard_orientation_mode(kurocat_core::KeyboardOrientation::Viewer);
            model
                .snapshot
                .settings
                .set_tail_key_mode(kurocat_core::TailKeyMode::Custom);
        }
        for width in [260.0_f32, 360.0, 480.0, 720.0] {
            let _ = model.update(PanelMessage::WindowResized {
                width,
                height: 640.0,
            });
            for theme in [PanelThemeMode::Dark, PanelThemeMode::Light] {
                model.theme_mode = theme;
                for tab in PanelTab::ALL {
                    let _ = model.update(PanelMessage::SelectTab(tab));
                    if tab == PanelTab::Wardrobe {
                        for slot in kurocat_core::WardrobeSlot::ALL {
                            let _ = model.update(PanelMessage::SelectWardrobeSlot(slot));
                            let _element = render_panel(&model);
                        }
                    } else {
                        let _element = render_panel(&model);
                    }
                }
            }
        }
    }
}

#[tokio::test]
async fn panel_desk_controls_round_trip_over_unix_ipc_and_drop_in_profile_losslessly() {
    use kurocat_core::profile::{
        load_settings_from_path, save_settings_in, settings_path_in, KeyboardOrientation,
        TailKeyMode,
    };
    use kurocat_core::CollarColor;
    use kurocat_panel::PanelEffect;
    use serde_json::json;

    let dir = tempdir().expect("create temp dir");
    let sock_path = dir.path().join("kurocat-wayland.sock");
    let profile_dir = dir.path().join("profile");

    let mut initial = DaemonSnapshot::default();
    initial.settings.cat_breed = "ragdoll".to_string();
    initial
        .settings
        .set_tail_key_ids(vec!["enter".to_string(), "tab".to_string()]);
    initial.settings.extra.insert(
        "catNameTags".to_string(),
        json!({
            "ragdoll": { "hidden": false, "name": "糯米", "material": "rose" }
        }),
    );
    initial.settings.extra.insert(
        "unknownUpstreamSetting".to_string(),
        json!({ "keep": true, "count": 9 }),
    );

    let mut server = PanelIpcServer::bind_at(&sock_path, initial).expect("bind server");
    let mut client = PanelIpcClient::connect_at_async(&sock_path)
        .await
        .expect("connect client");

    let PanelIpcEvent::Snapshot(welcome) =
        tokio::time::timeout(Duration::from_secs(2), client.recv())
            .await
            .unwrap()
            .unwrap()
    else {
        panic!("expected welcome snapshot");
    };

    let mut model = PanelModel::from_snapshot(*welcome);
    assert_eq!(model.cat_name_tag_input, "糯米");

    let mut outbound = Vec::new();
    outbound.extend(model.update(PanelMessage::ToggleTrackpadEnabled(true)));
    outbound.extend(model.update(PanelMessage::TogglePureDeskMode(true)));
    outbound.extend(model.update(PanelMessage::ToggleShowKeyBubbles(false)));
    outbound.extend(model.update(PanelMessage::SelectKeyboardOrientation(
        KeyboardOrientation::Viewer,
    )));
    outbound.extend(model.update(PanelMessage::SelectTailKeyMode(TailKeyMode::Edge)));
    outbound.extend(model.update(PanelMessage::SelectCollarColor(CollarColor::Pink)));
    let _ = model.update(PanelMessage::CatNameTagInputChanged("糯米团".to_string()));
    outbound.extend(model.update(PanelMessage::SubmitCatNameTag));

    for fx in outbound {
        if let PanelEffect::SendIpc(msg) = fx {
            client.send(msg).expect("send IPC msg");
        }
    }

    let mut latest_settings = None;
    let mut saw_set_orientation = false;
    let mut saw_set_tail_mode = false;
    for _ in 0..7 {
        let cmd = tokio::time::timeout(Duration::from_secs(2), server.recv())
            .await
            .unwrap()
            .unwrap();
        match cmd {
            PanelCommand::UpdateSettings { settings } => {
                latest_settings = Some(*settings);
            }
            PanelCommand::SetKeyboardOrientation {
                orientation: KeyboardOrientation::Viewer,
            } => {
                saw_set_orientation = true;
            }
            PanelCommand::SetTailKeyMode {
                mode: TailKeyMode::Edge,
            } => {
                saw_set_tail_mode = true;
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }
    assert!(saw_set_orientation, "expected SetKeyboardOrientation");
    assert!(saw_set_tail_mode, "expected SetTailKeyMode");

    let final_settings = latest_settings.expect("received UpdateSettings");
    save_settings_in(&profile_dir, &final_settings).expect("save to Drop-In Profile");

    let disk = load_settings_from_path(&settings_path_in(&profile_dir)).expect("reload from disk");
    assert!(disk.trackpad_enabled);
    assert!(disk.desk_peripherals_hidden());
    assert!(!disk.show_key_bubbles);
    assert_eq!(disk.keyboard_orientation, "viewer");
    assert_eq!(
        disk.keyboard_orientation_mode(),
        KeyboardOrientation::Viewer
    );
    assert_eq!(disk.tail_key_mode(), TailKeyMode::Edge);
    assert_eq!(disk.extra.get("tailKeyMode"), Some(&json!("edge")));
    assert_eq!(disk.tail_key_ids(), vec!["enter", "tab"]);
    assert_eq!(disk.collar_color(), CollarColor::Pink);
    assert_eq!(disk.cat_name_tag_name("ragdoll"), "糯米团");
    assert_eq!(disk.extra["catNameTags"]["ragdoll"]["hidden"], json!(false));
    assert_eq!(
        disk.extra["catNameTags"]["ragdoll"]["material"],
        json!("rose")
    );
    assert_eq!(
        disk.extra.get("unknownUpstreamSetting"),
        Some(&json!({ "keep": true, "count": 9 }))
    );

    client.disconnect();
    server.shutdown();
}

#[tokio::test]
async fn unix_socket_ipc_round_trips_hover_fade_purr_autostart_expressions_nick_prop_dock_and_inline_chat(
) {
    use kurocat_core::profile::{KeyboardOrientation, TailKeyMode};

    let dir = tempdir().expect("create temp runtime dir");
    let sock_path = dir.path().join("kurocat-wayland.sock");
    let mut server =
        PanelIpcServer::bind_at(&sock_path, DaemonSnapshot::default()).expect("bind IPC server");
    let mut client = PanelIpcClient::connect_at_async(&sock_path)
        .await
        .expect("connect client");
    let _welcome = tokio::time::timeout(Duration::from_secs(2), client.recv())
        .await
        .unwrap()
        .unwrap();

    let expected_cmds = vec![
        PanelCommand::SetHoverFadeMode { enabled: true },
        PanelCommand::SetSoundConfig {
            sound_enabled: true,
            typing_sound_enabled: false,
            idle_purr_enabled: true,
            sound_muted: false,
            sound_volume: 0.9,
        },
        PanelCommand::SetAutostart { enabled: true },
        PanelCommand::SetKeyboardOrientation {
            orientation: KeyboardOrientation::Viewer,
        },
        PanelCommand::SetTailKeyMode {
            mode: TailKeyMode::Off,
        },
        PanelCommand::SetExpression {
            expression: PetExpression::Wink,
        },
        PanelCommand::VisitUpdateNick {
            nick: "糯米团子".to_string(),
        },
        PanelCommand::VisitSetProp {
            prop: CompanionProp::Cafe,
        },
        PanelCommand::VisitSetDockMode {
            mode: GuestDockMode::CoType,
        },
        PanelCommand::VisitSetDockMode {
            mode: GuestDockMode::EdgeLeft,
        },
        PanelCommand::VisitSetDockMode {
            mode: GuestDockMode::EdgeRight,
        },
        PanelCommand::OpenInlineChat { guest: true },
    ];

    for cmd in &expected_cmds {
        client.send_command(cmd.clone()).expect("send command");
    }

    for expected in &expected_cmds {
        let received = tokio::time::timeout(Duration::from_secs(2), server.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&received, expected);
    }

    // Verify server's optimistic cached snapshot reflects mutations immediately
    let cached = server.latest_snapshot();
    assert!(cached.settings.hover_fade_enabled());
    assert!(cached.settings.idle_purr_enabled);
    assert!(cached.settings.autostart_enabled());
    assert_eq!(
        cached.settings.keyboard_orientation_mode(),
        KeyboardOrientation::Viewer
    );
    assert_eq!(cached.settings.tail_key_mode(), TailKeyMode::Off);
    assert_eq!(cached.active_expression, PetExpression::Wink);
    assert_eq!(cached.visit.my_nick, "糯米团子");
    assert_eq!(cached.visit.my_prop, CompanionProp::Cafe);
    assert_eq!(cached.visit.dock_mode, GuestDockMode::EdgeRight);

    server.shutdown();
}

#[tokio::test]
async fn bind_at_with_waker_wakes_sleeping_daemon_immediately_with_message_queued() {
    let dir = tempdir().expect("create temp runtime dir");
    let sock_path = dir.path().join("kurocat-waker.sock");

    let (wake_tx, wake_rx) = std::sync::mpsc::channel::<()>();
    let mut server =
        PanelIpcServer::bind_at_with_waker(&sock_path, DaemonSnapshot::default(), move || {
            let _ = wake_tx.send(());
        })
        .expect("bind IPC server with waker");

    let mut client = PanelIpcClient::connect_at_async(&sock_path)
        .await
        .expect("connect client");
    let _welcome = tokio::time::timeout(Duration::from_secs(2), client.recv())
        .await
        .expect("welcome timeout")
        .expect("welcome event");

    // Connecting alone must not fire spurious message wakeups
    assert!(wake_rx.try_recv().is_err());

    let sent_at = Instant::now();
    client
        .send_command(PanelCommand::SetPetVisible { visible: false })
        .expect("send hide command");

    // Simulate a 0 Hz / hidden daemon blocked on a 2s poll timeout: waker must interrupt immediately!
    tokio::task::spawn_blocking(move || {
        wake_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("expected immediate waker notification");
    })
    .await
    .unwrap();

    assert!(
        sent_at.elapsed() < Duration::from_millis(250),
        "expected instantaneous IPC wakeup (<250ms), took {:?}",
        sent_at.elapsed()
    );
    // Message must already be queued in inbound_rx when the waker fires
    assert_eq!(
        server.try_recv_message(),
        Some(PanelToDaemon::Command(PanelCommand::SetPetVisible {
            visible: false,
        }))
    );

    server.shutdown();
}

#[tokio::test]
async fn panel_wardrobe_controls_round_trip_over_unix_ipc_and_persist_wardrobe_json_losslessly() {
    use kurocat_core::{
        load_wardrobe_state, save_wardrobe_state, WardrobeSlot, WardrobeState, WardrobeTransform,
        UNTOUCHED_MINIGAME_FILES,
    };
    use kurocat_panel::PanelEffect;
    use serde_json::json;

    let dir = tempdir().expect("create temp dir");
    let sock_path = dir.path().join("kurocat-wardrobe.sock");
    let profile_dir = dir.path().join("profile");
    fs::create_dir_all(&profile_dir).expect("create profile dir");

    // Seed untouched mini-game files to prove save_wardrobe_state never alters them
    for &fname in UNTOUCHED_MINIGAME_FILES {
        fs::write(
            profile_dir.join(fname),
            format!(r#"{{"minigame":"{fname}","score":42}}"#),
        )
        .expect("seed minigame file");
    }

    let mut initial_wardrobe = WardrobeState::default();
    initial_wardrobe.extra.insert(
        "futurePlazaFeature".to_string(),
        json!({ "enabled": true, "season": "winter-2026" }),
    );
    initial_wardrobe.active_accessories.extra.insert(
        "customSticker".to_string(),
        json!({ "id": "star-paw", "opacity": 0.9 }),
    );

    let initial_snap = DaemonSnapshot {
        wardrobe: initial_wardrobe,
        ..Default::default()
    };

    let mut server = PanelIpcServer::bind_at(&sock_path, initial_snap).expect("bind server");
    let mut client = PanelIpcClient::connect_at_async(&sock_path)
        .await
        .expect("connect client");

    let PanelIpcEvent::Snapshot(welcome) =
        tokio::time::timeout(Duration::from_secs(2), client.recv())
            .await
            .unwrap()
            .unwrap()
    else {
        panic!("expected welcome snapshot");
    };

    let mut model = PanelModel::from_snapshot(*welcome);
    let _ = model.update(PanelMessage::SelectTab(PanelTab::Wardrobe));
    assert!(
        model.should_show_wardrobe_2d_notice(),
        "default 2D mode must display the 3D wardrobe notice"
    );

    let mut outbound = Vec::new();
    outbound.extend(model.update(PanelMessage::EquipWardrobeAccessory {
        slot: WardrobeSlot::HeadTop,
        item_id: Some("witch-hat".to_string()),
    }));
    outbound.extend(model.update(PanelMessage::ToggleWardrobeHeadset(true)));
    outbound.extend(model.update(PanelMessage::SelectWardrobeColor {
        slot: WardrobeSlot::HeadTop,
        color: "#3D7FD6".to_string(),
        accent: Some("#FFE066".to_string()),
    }));
    outbound.extend(model.update(PanelMessage::WardrobeOffsetXChanged(0.25)));
    outbound.extend(model.update(PanelMessage::WardrobeOffsetYChanged(-0.15)));
    outbound.extend(model.update(PanelMessage::WardrobeScaleChanged(1.20)));
    outbound.extend(model.update(PanelMessage::EquipWardrobeAccessory {
        slot: WardrobeSlot::Face,
        item_id: Some("round-glasses".to_string()),
    }));
    outbound.extend(model.update(PanelMessage::SelectWardrobeColor {
        slot: WardrobeSlot::Face,
        color: "#e87ea1".to_string(),
        accent: Some("#fff0c2".to_string()),
    }));
    outbound.extend(model.update(PanelMessage::ResetWardrobeSlot(WardrobeSlot::Face)));
    outbound.extend(model.update(PanelMessage::EquipWardrobeAccessory {
        slot: WardrobeSlot::Neck,
        item_id: Some("red-bowtie".to_string()),
    }));

    for fx in outbound {
        if let PanelEffect::SendIpc(msg) = fx {
            client.send(msg).expect("send wardrobe IPC msg");
        }
    }

    let expected_cmds = vec![
        PanelCommand::EquipWardrobeSlot {
            slot: WardrobeSlot::HeadTop,
            item_id: Some("witch-hat".to_string()),
        },
        PanelCommand::SetWardrobeHeadset { enabled: true },
        PanelCommand::SetWardrobeSlotColor {
            slot: WardrobeSlot::HeadTop,
            color: "#3d7fd6".to_string(),
            accent: Some("#ffe066".to_string()),
        },
        PanelCommand::SetWardrobeTransform {
            slot: WardrobeSlot::HeadTop,
            transform: WardrobeTransform::new(0.25, 0.0, 1.0),
        },
        PanelCommand::SetWardrobeTransform {
            slot: WardrobeSlot::HeadTop,
            transform: WardrobeTransform::new(0.25, -0.15, 1.0),
        },
        PanelCommand::SetWardrobeTransform {
            slot: WardrobeSlot::HeadTop,
            transform: WardrobeTransform::new(0.25, -0.15, 1.20),
        },
        PanelCommand::EquipWardrobeSlot {
            slot: WardrobeSlot::Face,
            item_id: Some("round-glasses".to_string()),
        },
        PanelCommand::SetWardrobeSlotColor {
            slot: WardrobeSlot::Face,
            color: "#e87ea1".to_string(),
            accent: Some("#fff0c2".to_string()),
        },
        PanelCommand::ResetWardrobeSlot {
            slot: WardrobeSlot::Face,
        },
        PanelCommand::EquipWardrobeSlot {
            slot: WardrobeSlot::Neck,
            item_id: Some("red-bowtie".to_string()),
        },
    ];

    for expected in &expected_cmds {
        let received = tokio::time::timeout(Duration::from_secs(2), server.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&received, expected);
    }

    let cached = server.latest_snapshot();
    assert_eq!(
        cached.wardrobe.equipped_slot(WardrobeSlot::HeadTop),
        Some("witch-hat")
    );
    assert_eq!(
        cached.wardrobe.slot_color(WardrobeSlot::HeadTop),
        Some("#3d7fd6")
    );
    assert_eq!(
        cached.wardrobe.slot_accent(WardrobeSlot::HeadTop),
        Some("#ffe066")
    );
    assert_eq!(
        cached.wardrobe.slot_transform(WardrobeSlot::HeadTop),
        WardrobeTransform::new(0.25, -0.15, 1.20)
    );
    assert_eq!(
        cached.wardrobe.equipped_slot(WardrobeSlot::Face),
        Some("round-glasses")
    );
    assert_eq!(cached.wardrobe.slot_color(WardrobeSlot::Face), None);
    assert_eq!(
        cached.wardrobe.slot_transform(WardrobeSlot::Face),
        WardrobeTransform::default()
    );
    assert_eq!(
        cached.wardrobe.equipped_slot(WardrobeSlot::Neck),
        Some("red-bowtie")
    );
    assert!(cached.wardrobe.headset_enabled());

    save_wardrobe_state(&profile_dir, &cached.wardrobe).expect("save wardrobe.json");
    let reloaded = load_wardrobe_state(&profile_dir).expect("reload wardrobe.json");
    assert_eq!(reloaded, cached.wardrobe);
    assert_eq!(
        reloaded.extra.get("futurePlazaFeature"),
        Some(&json!({ "enabled": true, "season": "winter-2026" }))
    );
    assert_eq!(
        reloaded.active_accessories.extra.get("customSticker"),
        Some(&json!({ "id": "star-paw", "opacity": 0.9 }))
    );

    for &fname in UNTOUCHED_MINIGAME_FILES {
        let raw = fs::read_to_string(profile_dir.join(fname)).expect("minigame file intact");
        assert_eq!(raw, format!(r#"{{"minigame":"{fname}","score":42}}"#));
    }

    client.disconnect();
    server.shutdown();
}

#[tokio::test]
async fn keyboard_orientation_and_tail_key_mode_cycle_and_persist_losslessly_in_drop_in_profile() {
    use kurocat_core::profile::{
        load_settings_from_path, save_settings_in, settings_path_in, KeyboardOrientation,
        TailKeyMode,
    };
    use kurocat_panel::PanelEffect;
    use serde_json::json;

    let dir = tempdir().expect("create temp dir");
    let sock_path = dir.path().join("kurocat-desk3d.sock");
    let profile_dir = dir.path().join("profile");

    let mut initial = DaemonSnapshot::default();
    initial.settings.set_tail_key_ids(vec![
        "enter".to_string(),
        "space".to_string(),
        "bslash".to_string(),
    ]);
    initial.settings.extra.insert(
        "upstreamExtraFlag".to_string(),
        json!({ "desk3d": true, "version": 2 }),
    );
    assert_eq!(
        initial.settings.keyboard_orientation_mode(),
        KeyboardOrientation::Cat
    );
    assert_eq!(initial.settings.tail_key_mode(), TailKeyMode::Smart);

    let mut server = PanelIpcServer::bind_at(&sock_path, initial).expect("bind IPC server");
    let mut client = PanelIpcClient::connect_at_async(&sock_path)
        .await
        .expect("connect client");
    let PanelIpcEvent::Snapshot(welcome) =
        tokio::time::timeout(Duration::from_secs(2), client.recv())
            .await
            .unwrap()
            .unwrap()
    else {
        panic!("expected welcome snapshot");
    };
    let mut model = PanelModel::from_snapshot(*welcome);

    for (orientation, tail_mode, expected_orient_str, expected_tail_str) in [
        (
            KeyboardOrientation::Viewer,
            TailKeyMode::Edge,
            "viewer",
            "edge",
        ),
        (KeyboardOrientation::Cat, TailKeyMode::Off, "cat", "off"),
        (
            KeyboardOrientation::Viewer,
            TailKeyMode::Custom,
            "viewer",
            "custom",
        ),
        (KeyboardOrientation::Cat, TailKeyMode::Smart, "cat", "smart"),
    ] {
        let mut effects = Vec::new();
        effects.extend(model.update(PanelMessage::SelectKeyboardOrientation(orientation)));
        effects.extend(model.update(PanelMessage::SelectTailKeyMode(tail_mode)));

        // Re-selecting the already-active values must be an idempotent no-op (zero redundant IPC)
        assert!(model
            .update(PanelMessage::SelectKeyboardOrientation(orientation))
            .is_empty());
        assert!(model
            .update(PanelMessage::SelectTailKeyMode(tail_mode))
            .is_empty());

        for fx in effects {
            if let PanelEffect::SendIpc(msg) = fx {
                client.send(msg).expect("send panel IPC command");
            }
        }

        let cmd_orient = tokio::time::timeout(Duration::from_secs(2), server.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            cmd_orient,
            PanelCommand::SetKeyboardOrientation { orientation }
        );

        let cmd_tail = tokio::time::timeout(Duration::from_secs(2), server.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(cmd_tail, PanelCommand::SetTailKeyMode { mode: tail_mode });

        let snap = server.latest_snapshot();
        save_settings_in(&profile_dir, &snap.settings).expect("persist settings.json");
        let reloaded =
            load_settings_from_path(&settings_path_in(&profile_dir)).expect("reload settings.json");

        assert_eq!(reloaded.keyboard_orientation, expected_orient_str);
        assert_eq!(reloaded.keyboard_orientation_mode(), orientation);
        assert_eq!(reloaded.tail_key_mode(), tail_mode);
        assert_eq!(
            reloaded.extra.get("tailKeyMode"),
            Some(&json!(expected_tail_str))
        );
        assert_eq!(
            reloaded.tail_key_ids(),
            vec!["enter", "space", "bslash"],
            "custom tailKeyIds must survive tailKeyMode & keyboardOrientation transitions losslessly"
        );
        assert_eq!(
            reloaded.extra.get("upstreamExtraFlag"),
            Some(&json!({ "desk3d": true, "version": 2 })),
            "unknown Drop-In Profile fields must round-trip untouched"
        );
    }

    client.disconnect();
    server.shutdown();
}

#[tokio::test]
async fn panel_glb_path_and_file_drop_import_remove_round_trip_over_unix_ipc() {
    use kurocat_core::{WardrobeImportedAccessory, WardrobeSlot, WardrobeState};
    use kurocat_panel::PanelEffect;
    use std::path::PathBuf;

    let dir = tempdir().expect("temp runtime dir");
    let sock_path = dir.path().join("kurocat-glb-ipc.sock");

    let mut initial_wardrobe = WardrobeState::default();
    let existing = WardrobeImportedAccessory {
        id: "acc-3d-face-community:glb-visor-99887766".to_string(),
        source_skin_id: None,
        dimension: Some("3d".to_string()),
        slot: "face".to_string(),
        accessory_id: "community:glb-visor-99887766".to_string(),
        name: "霓虹面罩".to_string(),
        short_code: None,
        community_mode: Some("glb_3d".to_string()),
        has_community_spec: true,
        color: None,
        accent: None,
        transform: None,
        has_custom_image: false,
        image_hash: None,
        imported_at: 1735200123,
        extra: serde_json::Map::new(),
    };
    initial_wardrobe.imported_accessories.push(existing.clone());
    initial_wardrobe.equip_slot(WardrobeSlot::Face, Some(existing.accessory_id.clone()));

    let mut server = PanelIpcServer::bind_at(
        &sock_path,
        DaemonSnapshot {
            wardrobe: initial_wardrobe,
            ..Default::default()
        },
    )
    .expect("bind server");
    let mut client = PanelIpcClient::connect_at_async(&sock_path)
        .await
        .expect("connect client");

    let PanelIpcEvent::Snapshot(welcome) =
        tokio::time::timeout(Duration::from_secs(2), client.recv())
            .await
            .unwrap()
            .unwrap()
    else {
        panic!("expected welcome snapshot");
    };

    let mut model = PanelModel::from_snapshot(*welcome);

    // 1. Path submission on `headTop` + native `WindowFileDropped` on `neck` + `RemoveWardrobeImportedAccessory` on `face`
    let _ = model.update(PanelMessage::SelectTab(PanelTab::Wardrobe));
    let _ = model.update(PanelMessage::SelectWardrobeSlot(WardrobeSlot::HeadTop));
    let _ = model.update(PanelMessage::WardrobeGlbPathInputChanged(
        "/tmp/star_crown.glb".to_string(),
    ));
    let mut outbound = Vec::new();
    outbound.extend(model.update(PanelMessage::SubmitWardrobeGlbImport));
    let _ = model.update(PanelMessage::SelectWardrobeSlot(WardrobeSlot::Neck));
    outbound.extend(model.update(PanelMessage::WindowFileDropped(PathBuf::from(
        "/tmp/silk_ribbon.glb",
    ))));
    let _ = model.update(PanelMessage::SelectWardrobeSlot(WardrobeSlot::Face));
    outbound.extend(model.update(PanelMessage::WindowFileDropped(PathBuf::from(
        "/tmp/star_cheek.png",
    ))));
    outbound.extend(model.update(PanelMessage::RemoveWardrobeImportedAccessory(
        existing.id.clone(),
    )));

    for fx in outbound {
        if let PanelEffect::SendIpc(msg) = fx {
            client.send(msg).expect("send glb IPC msg");
        }
    }

    let expected_cmds = [
        PanelCommand::ImportWardrobeGlb {
            path: "/tmp/star_crown.glb".to_string(),
            slot: WardrobeSlot::HeadTop,
            name: None,
        },
        PanelCommand::ImportWardrobeGlb {
            path: "/tmp/silk_ribbon.glb".to_string(),
            slot: WardrobeSlot::Neck,
            name: None,
        },
        PanelCommand::ImportWardrobeSticker {
            path: "/tmp/star_cheek.png".to_string(),
            slot: WardrobeSlot::Face,
            name: None,
        },
        PanelCommand::RemoveWardrobeAccessory {
            item_id: existing.id,
        },
    ];
    for expected in &expected_cmds {
        let received = tokio::time::timeout(Duration::from_secs(2), server.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&received, expected);
    }

    let cached = server.latest_snapshot();
    assert!(cached.wardrobe.imported_accessories.is_empty());
    assert_eq!(cached.wardrobe.equipped_slot(WardrobeSlot::Face), None);

    client.disconnect();
    server.shutdown();
}

#[tokio::test]
async fn broadcast_focus_tab_switches_already_open_panel_over_unix_socket() {
    use kurocat_core::PanelTabTarget;

    let dir = tempdir().expect("create temp runtime dir");
    let sock_path = dir.path().join("kurocat-focus-tab.sock");

    let mut server =
        PanelIpcServer::bind_at(&sock_path, DaemonSnapshot::default()).expect("bind IPC server");
    let mut client = PanelIpcClient::connect_at_async(&sock_path)
        .await
        .expect("connect IPC client");

    // Drain initial welcome snapshot
    let welcome = tokio::time::timeout(Duration::from_secs(2), client.recv())
        .await
        .unwrap()
        .unwrap();
    let PanelIpcEvent::Snapshot(snap) = welcome else {
        panic!("expected initial welcome snapshot, got {welcome:?}");
    };
    let mut model = PanelModel::from_snapshot(*snap);
    assert_eq!(model.active_tab, PanelTab::Settings);

    for (target, expected_tab) in [
        (PanelTabTarget::Wardrobe, PanelTab::Wardrobe),
        (PanelTabTarget::Visit, PanelTab::Visit),
        (PanelTabTarget::Settings, PanelTab::Settings),
    ] {
        server.broadcast_focus_tab(target);
        let ev = tokio::time::timeout(Duration::from_secs(2), client.recv())
            .await
            .expect("receive FocusTab event in time")
            .expect("FocusTab event");
        assert_eq!(ev, PanelIpcEvent::FocusTab(target));

        let fx = model.update(PanelMessage::IpcFocusTabReceived(target));
        assert!(fx.is_empty());
        assert_eq!(model.active_tab, expected_tab);
    }

    client.disconnect();
    server.shutdown();
}

#[tokio::test]
async fn plush_fur_3d_toggle_roundtrips_over_unix_socket_and_preserves_unknown_settings_fields() {
    use kurocat_panel::PanelEffect;
    use serde_json::json;

    let dir = tempdir().expect("create temp runtime dir");
    let sock_path = dir.path().join("kurocat-plush-fur.sock");

    let mut initial = DaemonSnapshot::default();
    initial
        .settings
        .extra
        .insert("unknownOfficialKey".to_string(), json!({ "tier": 3 }));

    let mut server = PanelIpcServer::bind_at(&sock_path, initial).expect("bind IPC server");
    let mut client = PanelIpcClient::connect_at_async(&sock_path)
        .await
        .expect("connect IPC client");

    let welcome = tokio::time::timeout(Duration::from_secs(2), client.recv())
        .await
        .unwrap()
        .unwrap();
    let PanelIpcEvent::Snapshot(snap) = welcome else {
        panic!("expected initial welcome snapshot, got {welcome:?}");
    };

    let mut model = PanelModel::from_snapshot(*snap);
    assert!(model.snapshot.settings.plush_fur_3d_enabled());

    for fx in model.update(PanelMessage::TogglePlushFur3d(false)) {
        if let PanelEffect::SendIpc(msg) = fx {
            client.send(msg).expect("send SetPlushFur3d(false)");
        }
    }
    // Follow immediately with ResetPosition to verify optimistic server snapshot preserves `plushFur3d: false`
    // AND unknown `settings.json` fields!
    client
        .send(PanelToDaemon::ResetPosition)
        .expect("send ResetPosition");

    let cmd1 = tokio::time::timeout(Duration::from_secs(2), server.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cmd1, PanelCommand::SetPlushFur3d { enabled: false });

    let cmd2 = tokio::time::timeout(Duration::from_secs(2), server.recv())
        .await
        .unwrap()
        .unwrap();
    match cmd2 {
        PanelCommand::UpdateSettings { settings } => {
            assert!(!settings.plush_fur_3d_enabled());
            assert_eq!(
                settings.extra.get("unknownOfficialKey"),
                Some(&json!({ "tier": 3 }))
            );
        }
        other => panic!("expected UpdateSettings, got {other:?}"),
    }

    assert!(!server.latest_snapshot().settings.plush_fur_3d_enabled());
    client.disconnect();
    server.shutdown();
}

#[tokio::test]
async fn compositor_awareness_backend_transitions_and_lossless_hide_app_ids_roundtrip_over_ipc() {
    use kurocat_core::ipc::CompositorAwarenessBackend;
    use kurocat_panel::PanelEffect;

    let dir = tempdir().expect("create temp runtime dir");
    let sock_path = dir.path().join("kurocat-compositor-awareness.sock");

    let mut initial = DaemonSnapshot {
        compositor_awareness_active: true,
        compositor_awareness_backend: CompositorAwarenessBackend::ForeignToplevel,
        ..Default::default()
    };
    initial
        .settings
        .set_niri_hide_app_ids(vec!["mpv".to_string()]);

    let mut server = PanelIpcServer::bind_at(&sock_path, initial).expect("bind IPC server");
    let mut client = PanelIpcClient::connect_at_async(&sock_path)
        .await
        .expect("connect IPC client");

    let welcome = tokio::time::timeout(Duration::from_secs(2), client.recv())
        .await
        .unwrap()
        .unwrap();
    let PanelIpcEvent::Snapshot(snap) = welcome else {
        panic!("expected welcome snapshot, got {welcome:?}");
    };

    let mut model = PanelModel::from_snapshot(*snap);
    assert_eq!(
        model.compositor_awareness_backend(),
        CompositorAwarenessBackend::ForeignToplevel
    );
    let _ = render_panel(&model);

    // Edit and submit hideAppIds under ForeignToplevel mode
    let _ = model.update(PanelMessage::NiriHideAppIdsInputChanged(
        "mpv, com.obsproject.Studio".to_string(),
    ));
    for fx in model.update(PanelMessage::SubmitNiriHideAppIds) {
        if let PanelEffect::SendIpc(msg) = fx {
            client.send(msg).expect("send SetNiriAwarenessConfig");
        }
    }

    let cmd = tokio::time::timeout(Duration::from_secs(2), server.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        cmd,
        PanelCommand::SetNiriAwarenessConfig {
            hide_on_overview: true,
            hide_app_ids: vec!["mpv".to_string(), "com.obsproject.Studio".to_string()],
        }
    );

    // Broadcast backend transition ForeignToplevel -> NiriIpc -> None (KWin) and verify lossless preservation
    for backend in [
        CompositorAwarenessBackend::NiriIpc,
        CompositorAwarenessBackend::None,
    ] {
        let mut next = server.latest_snapshot();
        next.compositor_awareness_active = backend.is_active();
        next.compositor_awareness_backend = backend;
        server.broadcast_snapshot(next);

        let ev = tokio::time::timeout(Duration::from_secs(2), client.recv())
            .await
            .unwrap()
            .unwrap();
        let PanelIpcEvent::Snapshot(incoming) = ev else {
            panic!("expected snapshot push, got {ev:?}");
        };
        let _ = model.update(PanelMessage::IpcSnapshotReceived(incoming));
        assert_eq!(model.compositor_awareness_backend(), backend);
        assert_eq!(
            model.snapshot.settings.niri_hide_app_ids(),
            vec!["mpv", "com.obsproject.Studio"]
        );
        let _ = render_panel(&model);
    }

    client.disconnect();
    server.shutdown();
}

#[tokio::test]
async fn rapid_30_step_slider_drag_over_unix_ipc_eliminates_rollbacks_and_flushes_on_release() {
    use kurocat_panel::{ActiveSliderDrag, PanelEffect};

    let dir = tempdir().expect("create temp runtime dir");
    let sock_path = dir.path().join("kurocat-slider-drag.sock");

    let mut initial = DaemonSnapshot::default();
    initial.settings.scale = 0.60;

    let mut server = PanelIpcServer::bind_at(&sock_path, initial.clone()).expect("bind server");
    let mut client = PanelIpcClient::connect_at_async(&sock_path)
        .await
        .expect("connect client");

    let PanelIpcEvent::Snapshot(welcome) =
        tokio::time::timeout(Duration::from_secs(2), client.recv())
            .await
            .unwrap()
            .unwrap()
    else {
        panic!("expected welcome snapshot");
    };

    let mut model = PanelModel::from_snapshot(*welcome);
    let mut rollbacks = 0usize;

    for step in 0_u32..30 {
        let target_scale = 0.60_f32 + (step as f32) * 0.02;
        for fx in model.update(PanelMessage::ScaleChanged(target_scale)) {
            if let PanelEffect::SendIpc(wire) = fx {
                client.send(wire).expect("send SetScale");
            }
        }
        assert_eq!(model.active_slider_drag, Some(ActiveSliderDrag::Scale));

        // Simulate lagging daemon BroadcastSnapshot echoes trailing behind the user's thumb
        let lagged_step = step.saturating_sub(6);
        let mut lagging_snap = initial.clone();
        lagging_snap.settings.scale = f64::from(0.60_f32 + (lagged_step as f32) * 0.02);
        server.broadcast_snapshot(lagging_snap);

        let ev = tokio::time::timeout(Duration::from_secs(2), client.recv())
            .await
            .unwrap()
            .unwrap();
        if let PanelIpcEvent::Snapshot(incoming) = ev {
            let before = model.snapshot.settings.scale;
            let _ = model.update(PanelMessage::IpcSnapshotReceived(incoming));
            let after = model.snapshot.settings.scale;
            if after + 0.001 < before {
                rollbacks += 1;
            }
        }
    }

    assert_eq!(rollbacks, 0, "expected 0 slider rollbacks across 30 steps");
    assert!((model.snapshot.settings.scale - 1.18).abs() < 1e-6);

    // Release thumb -> emits FlushPendingSaves over Unix socket IPC
    for fx in model.update(PanelMessage::ScaleReleased) {
        if let PanelEffect::SendIpc(wire) = fx {
            client.send(wire).expect("send FlushPendingSaves");
        }
    }
    assert_eq!(model.active_slider_drag, None);

    // Drain server commands and verify all SetScale steps followed by final FlushPendingSaves arrived
    let mut saw_final_scale = false;
    let mut saw_flush = false;
    while !saw_flush {
        let cmd = tokio::time::timeout(Duration::from_secs(2), server.recv())
            .await
            .unwrap()
            .unwrap();
        match cmd {
            PanelCommand::SetScale { scale } if (scale - 1.18).abs() < 1e-6 => {
                saw_final_scale = true;
            }
            PanelCommand::SetScale { .. } => {}
            PanelCommand::FlushPendingSaves => {
                saw_flush = true;
            }
            other => panic!("unexpected IPC command: {other:?}"),
        }
    }
    assert!(saw_final_scale);
    assert!(saw_flush);

    client.disconnect();
    server.shutdown();
}
