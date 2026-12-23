//! Loopback mock-WebSocket integration tests for `kurocat-visit`.
//!
//! Binds `127.0.0.1:0` with `tokio::net::TcpListener` + `tokio_tungstenite::accept_async`
//! to verify the complete official KuroCat Visit wire handshake, frame schemas, RTT/clock
//! offset estimation, real-time `v_key`/`v_bubble`/`v_skin`/`v_prop`/`v_pet` round-trips,
//! exponential-backoff reconnect, periodic keepalive `ping`, and graceful `1000` shutdown.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use kurocat_core::VisitConnectionState;
use kurocat_visit::{
    VisitCatAppearance, VisitClientConfig, VisitClientHandle, VisitDoorPolicy, VisitEvent,
    VisitHubMode, VisitPetKind, VisitRoomRole, VisitWireProp,
};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::time::timeout;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::{Message, Utf8Bytes};

const TEST_TIMEOUT: Duration = Duration::from_secs(5);

const FORBIDDEN_FORK_KEYS: &[&str] = &[
    "visitGuestShowTyping",
    "visit_guest_show_typing",
    "showGuestTyping",
    "show_guest_typing",
    "menuPinned",
    "menu_pinned",
    "menuWidth",
    "menu_width",
    "menuHeight",
    "menu_height",
    "grabCoordinateMode",
    "overlayMode",
];

fn assert_no_fork_keys(val: &Value) {
    match val {
        Value::Object(map) => {
            for (k, v) in map {
                assert!(
                    !FORBIDDEN_FORK_KEYS.contains(&k.as_str()),
                    "forbidden fork-only key `{k}` leaked onto wire: {val}"
                );
                assert_no_fork_keys(v);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                assert_no_fork_keys(item);
            }
        }
        _ => {}
    }
}

async fn recv_json_frame<S>(ws: &mut S) -> Value
where
    S: StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    loop {
        let msg = timeout(TEST_TIMEOUT, ws.next())
            .await
            .expect("timed out waiting for client WS frame")
            .expect("WS stream closed unexpectedly")
            .expect("WS read error");
        if let Message::Text(text) = msg {
            let parsed: Value =
                serde_json::from_str(text.as_str()).expect("client sent invalid JSON");
            assert_no_fork_keys(&parsed);
            return parsed;
        }
    }
}

async fn send_json_frame<S>(ws: &mut S, payload: Value)
where
    S: SinkExt<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
{
    ws.send(Message::Text(Utf8Bytes::from(payload.to_string())))
        .await
        .expect("server failed sending JSON frame");
}

async fn next_matching_event<F>(handle: &mut VisitClientHandle, mut pred: F) -> VisitEvent
where
    F: FnMut(&VisitEvent) -> bool,
{
    loop {
        let ev = timeout(TEST_TIMEOUT, handle.recv())
            .await
            .expect("timed out waiting for VisitEvent")
            .expect("VisitEvent stream ended prematurely");
        if pred(&ev) {
            return ev;
        }
    }
}

#[tokio::test]
async fn full_live_visit_handshake_knock_realtime_frames_leave_and_clean_shutdown() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback TcpListener");
    let addr = listener.local_addr().expect("local_addr");
    let ws_url = format!("ws://{addr}/ws/visit");

    let server_task = tokio::spawn(async move {
        let (tcp, _) = timeout(TEST_TIMEOUT, listener.accept())
            .await
            .expect("accept timeout")
            .expect("accept tcp");
        let mut ws = accept_async(tcp).await.expect("accept_async ws");

        // 1. Expect exact `register` frame on open
        let reg = recv_json_frame(&mut ws).await;
        assert_eq!(
            reg,
            json!({
                "t": "register",
                "uid": "KC-7K9M3P2",
                "nick": "小黑",
                "breed": "black",
                "doorPolicy": "friends",
                "friendUids": ["KC-9P4Q2W8"]
            })
        );

        send_json_frame(
            &mut ws,
            json!({
                "t": "registered",
                "uid": "KC-7K9M3P2",
                "assigned": false,
                "nick": "小黑",
                "onlineCount": 64
            }),
        )
        .await;

        // 2. Expect immediate post-register `ping` and reply `pong` (+250ms simulated server offset)
        let ping = recv_json_frame(&mut ws).await;
        assert_eq!(ping["t"], "ping");
        let c0 = ping["c0"].as_u64().expect("ping c0 u64");
        assert!(c0 > 0);
        send_json_frame(&mut ws, json!({ "t": "pong", "c0": c0, "s": c0 + 250 })).await;

        // 3. Expect `check_friends` and reply `friends_status`
        let check = recv_json_frame(&mut ws).await;
        assert_eq!(
            check,
            json!({
                "t": "check_friends",
                "uids": ["KC-9P4Q2W8"]
            })
        );
        send_json_frame(
            &mut ws,
            json!({
                "t": "friends_status",
                "friends": {
                    "KC-9P4Q2W8": { "online": true, "nick": "糯米布偶" }
                }
            }),
        )
        .await;

        // 4. Expect outgoing `knock` -> reply `knock_sent`
        let knock = recv_json_frame(&mut ws).await;
        assert_eq!(knock["t"], "knock");
        assert_eq!(knock["targetUid"], "KC-9P4Q2W8");
        assert_eq!(knock["mode"], "desk");
        assert_eq!(knock["appearance"]["skin"]["id"], "black");
        send_json_frame(
            &mut ws,
            json!({
                "t": "knock_sent",
                "targetUid": "KC-9P4Q2W8",
                "targetNick": "糯米布偶"
            }),
        )
        .await;

        // Also test incoming knock + `knock_reply` -> `room_joined`
        let peer_app = VisitCatAppearance::from_breed("ragdoll", Some("糯米"));
        send_json_frame(
            &mut ws,
            json!({
                "t": "incoming_knock",
                "fromUid": "KC-9P4Q2W8",
                "fromNick": "糯米布偶",
                "fromBreed": "ragdoll",
                "mode": "desk",
                "fromAppearance": peer_app
            }),
        )
        .await;

        let knock_reply = recv_json_frame(&mut ws).await;
        assert_eq!(
            knock_reply,
            json!({
                "t": "knock_reply",
                "fromUid": "KC-9P4Q2W8",
                "accept": true,
                "mode": "desk"
            })
        );

        send_json_frame(
            &mut ws,
            json!({
                "t": "room_joined",
                "roomId": "room-wayland-15",
                "role": "host",
                "mode": "desk",
                "matched": false,
                "anonymous": false,
                "freeChatUnlocked": true,
                "peer": {
                    "uid": "KC-9P4Q2W8",
                    "nick": "糯米布偶",
                    "breed": "ragdoll"
                },
                "peerAppearance": peer_app
            }),
        )
        .await;

        // 5a. v_key round-trip
        let v_key = recv_json_frame(&mut ws).await;
        assert_eq!(v_key, json!({ "t": "v_key", "z": 2 }));
        send_json_frame(&mut ws, json!({ "t": "v_key", "z": 3 })).await;

        // 5b. v_bubble round-trip
        let v_bubble = recv_json_frame(&mut ws).await;
        assert_eq!(
            v_bubble,
            json!({ "t": "v_bubble", "text": "欢迎来桌面串门！" })
        );
        send_json_frame(
            &mut ws,
            json!({ "t": "v_bubble", "text": "来啦喵！一起摸鱼~" }),
        )
        .await;

        // 5c. v_skin round-trip
        let v_skin = recv_json_frame(&mut ws).await;
        assert_eq!(v_skin["t"], "v_skin");
        assert_eq!(v_skin["appearance"]["skin"]["id"], "calico");
        assert_eq!(v_skin["appearance"]["renderMode"], "2d");
        send_json_frame(
            &mut ws,
            json!({
                "t": "v_skin",
                "appearance": VisitCatAppearance::from_breed("siamese", Some("暹罗"))
            }),
        )
        .await;

        // 5d. v_prop round-trip
        let v_prop = recv_json_frame(&mut ws).await;
        assert_eq!(
            v_prop,
            json!({ "t": "v_prop", "prop": "book", "detach": 1 })
        );
        send_json_frame(&mut ws, json!({ "t": "v_prop", "prop": "pure" })).await;

        // 5e. v_pet round-trip
        let v_pet = recv_json_frame(&mut ws).await;
        assert_eq!(v_pet, json!({ "t": "v_pet", "kind": "chin" }));
        send_json_frame(&mut ws, json!({ "t": "v_pet", "kind": "head" })).await;

        // 6. leave
        let leave = recv_json_frame(&mut ws).await;
        assert_eq!(leave, json!({ "t": "leave" }));
        send_json_frame(
            &mut ws,
            json!({
                "t": "peer_left",
                "uid": "KC-9P4Q2W8",
                "nick": "糯米布偶",
                "reason": "left"
            }),
        )
        .await;

        // 7. Expect clean WebSocket Close(1000, "bye") on shutdown
        let close_msg = timeout(TEST_TIMEOUT, ws.next())
            .await
            .expect("timed out waiting for close frame")
            .expect("stream ended before close frame")
            .expect("close frame read error");
        match close_msg {
            Message::Close(Some(frame)) => {
                assert_eq!(frame.code, CloseCode::Normal);
                assert_eq!(frame.reason.as_str(), "bye");
            }
            other => panic!("expected graceful Close(Normal, \"bye\"), got {other:?}"),
        }
    });

    let config = VisitClientConfig::new("KC-7K9M3P2", "小黑", "black")
        .with_ws_url(ws_url)
        .with_door_policy(VisitDoorPolicy::Friends, vec!["KC-9P4Q2W8".to_string()]);

    let mut client = VisitClientHandle::connect(config).expect("spawn VisitClientHandle");
    let mut sub = client.subscribe();

    // Verify Connecting -> Registered -> Online -> Pong
    let reg_ev =
        next_matching_event(&mut client, |e| matches!(e, VisitEvent::Registered { .. })).await;
    assert_eq!(
        reg_ev,
        VisitEvent::Registered {
            uid: "KC-7K9M3P2".to_string(),
            reassigned: false,
            nick: "小黑".to_string(),
            online_count: 64,
            server_ms: None,
        }
    );

    let online_ev = next_matching_event(&mut client, |e| {
        matches!(
            e,
            VisitEvent::ConnectionChanged {
                state: VisitConnectionState::Online,
                ..
            }
        )
    })
    .await;
    if let VisitEvent::ConnectionChanged { online_count, .. } = online_ev {
        assert_eq!(online_count, 64);
    }

    let pong_ev = next_matching_event(&mut client, |e| matches!(e, VisitEvent::Pong { .. })).await;
    if let VisitEvent::Pong {
        rtt_ms,
        clock_offset_ms,
        ..
    } = pong_ev
    {
        assert!(rtt_ms < 500, "unexpected loopback RTT: {rtt_ms}ms");
        assert!(
            (150..=350).contains(&clock_offset_ms),
            "expected clock offset near +250ms, got {clock_offset_ms}ms"
        );
    }

    // Check friends
    client
        .check_friends(vec!["KC-9P4Q2W8".to_string()])
        .expect("send check_friends");
    let friends_ev = next_matching_event(&mut client, |e| {
        matches!(e, VisitEvent::FriendsStatus { .. })
    })
    .await;
    if let VisitEvent::FriendsStatus { friends } = friends_ev {
        assert!(friends["KC-9P4Q2W8"].online);
        assert_eq!(friends["KC-9P4Q2W8"].nick.as_deref(), Some("糯米布偶"));
    }

    // Knock + IncomingKnock + ReplyKnock -> RoomJoined
    client
        .knock(
            "KC-9P4Q2W8",
            VisitHubMode::Desk,
            Some(VisitCatAppearance::from_breed("black", Some("小黑"))),
        )
        .expect("send knock");
    let sent_ev =
        next_matching_event(&mut client, |e| matches!(e, VisitEvent::KnockSent { .. })).await;
    assert_eq!(
        sent_ev,
        VisitEvent::KnockSent {
            target_uid: "KC-9P4Q2W8".to_string(),
            target_nick: "糯米布偶".to_string(),
        }
    );

    let incoming_ev =
        next_matching_event(&mut client, |e| matches!(e, VisitEvent::IncomingKnock(_))).await;
    if let VisitEvent::IncomingKnock(knock) = incoming_ev {
        assert_eq!(knock.from_uid, "KC-9P4Q2W8");
        assert_eq!(knock.from_breed, "ragdoll");
    }

    client
        .reply_knock("KC-9P4Q2W8", true, VisitHubMode::Desk)
        .expect("send reply_knock");

    let joined_ev =
        next_matching_event(&mut client, |e| matches!(e, VisitEvent::RoomJoined { .. })).await;
    if let VisitEvent::RoomJoined {
        room,
        peer_appearance,
    } = joined_ev
    {
        assert_eq!(room.room_id, "room-wayland-15");
        assert_eq!(room.role, VisitRoomRole::Host);
        assert_eq!(room.peer.uid, "KC-9P4Q2W8");
        assert_eq!(peer_appearance.expect("peer appearance").skin.id, "ragdoll");
    }

    // Real-time Visit frames round-trip: v_key, v_bubble, v_skin, v_prop, v_pet
    client.send_key_pulse(2).expect("send v_key");
    assert_eq!(
        next_matching_event(&mut client, |e| matches!(
            e,
            VisitEvent::RemoteKeyPulse { .. }
        ))
        .await,
        VisitEvent::RemoteKeyPulse { zone: 3 }
    );

    client
        .send_bubble("欢迎来桌面串门！", None)
        .expect("send v_bubble");
    assert_eq!(
        next_matching_event(&mut client, |e| matches!(
            e,
            VisitEvent::RemoteBubble { .. }
        ))
        .await,
        VisitEvent::RemoteBubble {
            text: "来啦喵！一起摸鱼~".to_string(),
            preset_id: None,
        }
    );

    client
        .send_skin(VisitCatAppearance::from_breed("calico", Some("三花")))
        .expect("send v_skin");
    let skin_ev =
        next_matching_event(&mut client, |e| matches!(e, VisitEvent::RemoteSkin { .. })).await;
    if let VisitEvent::RemoteSkin { appearance } = skin_ev {
        assert_eq!(appearance.expect("siamese appearance").skin.id, "siamese");
    }

    client
        .send_prop(VisitWireProp::Book, true)
        .expect("send v_prop");
    assert_eq!(
        next_matching_event(&mut client, |e| matches!(e, VisitEvent::RemoteProp { .. })).await,
        VisitEvent::RemoteProp {
            prop: VisitWireProp::Pure,
            detach: false,
        }
    );

    client.send_pet(VisitPetKind::Chin).expect("send v_pet");
    assert_eq!(
        next_matching_event(&mut client, |e| matches!(e, VisitEvent::RemotePet { .. })).await,
        VisitEvent::RemotePet {
            kind: VisitPetKind::Head,
        }
    );

    // Leave room
    client.leave().expect("send leave");
    assert_eq!(
        next_matching_event(&mut client, |e| matches!(e, VisitEvent::PeerLeft { .. })).await,
        VisitEvent::PeerLeft {
            uid: "KC-9P4Q2W8".to_string(),
            nick: "糯米布偶".to_string(),
            reason: "left".to_string(),
        }
    );

    // Verify broadcast subscriber also received live events
    assert!(sub.try_recv().is_ok());

    // Clean shutdown
    client.shutdown().await.expect("clean client shutdown");
    timeout(TEST_TIMEOUT, server_task)
        .await
        .expect("server task timeout")
        .expect("server task join");
}

#[tokio::test]
async fn reconnects_automatically_after_drop_and_sends_periodic_keepalive_pings() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback TcpListener");
    let addr = listener.local_addr().expect("local_addr");
    let ws_url = format!("ws://{addr}/ws/visit");

    let server_task = tokio::spawn(async move {
        // Session 1: accept, register, join room, then abruptly drop socket!
        {
            let (tcp1, _) = timeout(TEST_TIMEOUT, listener.accept())
                .await
                .expect("accept 1")
                .expect("tcp 1");
            let mut ws1 = accept_async(tcp1).await.expect("ws 1");
            let reg1 = recv_json_frame(&mut ws1).await;
            assert_eq!(reg1["t"], "register");
            send_json_frame(
                &mut ws1,
                json!({ "t": "registered", "uid": "KC-7K9M3P2", "onlineCount": 5 }),
            )
            .await;
            send_json_frame(
                &mut ws1,
                json!({
                    "t": "room_joined",
                    "roomId": "room-drop",
                    "role": "guest",
                    "mode": "desk",
                    "peer": { "uid": "KC-9P4Q2W8", "nick": "橘座", "breed": "orange-tabby" }
                }),
            )
            .await;
            // Give client a moment to observe room_joined, then drop socket
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        // Session 2: verify automatic reconnect + periodic keepalive `ping`
        let (tcp2, _) = timeout(TEST_TIMEOUT, listener.accept())
            .await
            .expect("accept 2 (reconnect)")
            .expect("tcp 2");
        let mut ws2 = accept_async(tcp2).await.expect("ws 2");
        let reg2 = recv_json_frame(&mut ws2).await;
        assert_eq!(reg2["t"], "register");
        send_json_frame(
            &mut ws2,
            json!({ "t": "registered", "uid": "KC-7K9M3P2", "onlineCount": 6 }),
        )
        .await;

        // Expect periodic keepalive `ping` (since immediate_ping_on_register is false in this test)
        let keepalive_ping = recv_json_frame(&mut ws2).await;
        assert_eq!(keepalive_ping["t"], "ping");
        let c0 = keepalive_ping["c0"].as_u64().unwrap();
        send_json_frame(&mut ws2, json!({ "t": "pong", "c0": c0, "s": c0 + 10 })).await;

        // Wait for clean shutdown close frame
        let _ = timeout(TEST_TIMEOUT, ws2.next()).await;
    });

    let mut config = VisitClientConfig::new("KC-7K9M3P2", "小黑", "black").with_ws_url(ws_url);
    config.reconnect_min_delay = Duration::from_millis(40);
    config.reconnect_max_delay = Duration::from_millis(160);
    config.ping_interval = Duration::from_millis(60);
    config.immediate_ping_on_register = false;

    let mut client = VisitClientHandle::connect(config).expect("spawn client");

    // Wait for initial room join
    next_matching_event(&mut client, |e| matches!(e, VisitEvent::RoomJoined { .. })).await;

    // Socket drop must synthesize `PeerLeft { reason: "network_lost" }` and transition through `Reconnecting` -> `Online`
    let lost_ev =
        next_matching_event(&mut client, |e| matches!(e, VisitEvent::PeerLeft { .. })).await;
    assert_eq!(
        lost_ev,
        VisitEvent::PeerLeft {
            uid: "KC-9P4Q2W8".to_string(),
            nick: "橘座".to_string(),
            reason: "network_lost".to_string(),
        }
    );

    next_matching_event(&mut client, |e| {
        matches!(
            e,
            VisitEvent::ConnectionChanged {
                state: VisitConnectionState::Reconnecting,
                ..
            }
        )
    })
    .await;

    // Reconnected session receives Registered(online_count: 6) and periodic Pong!
    let rereg_ev = next_matching_event(&mut client, |e| {
        matches!(
            e,
            VisitEvent::Registered {
                online_count: 6,
                ..
            }
        )
    })
    .await;
    assert!(matches!(
        rereg_ev,
        VisitEvent::Registered {
            online_count: 6,
            ..
        }
    ));

    next_matching_event(&mut client, |e| matches!(e, VisitEvent::Pong { .. })).await;

    client.shutdown().await.expect("shutdown");
    timeout(TEST_TIMEOUT, server_task)
        .await
        .expect("server join timeout")
        .expect("server join");
}

#[tokio::test]
async fn handles_profile_door_policy_uid_friends_knock_cancel_and_validated_redirect() {
    let gateway_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind gateway");
    let gateway_addr = gateway_listener.local_addr().unwrap();

    let node_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind target relay node");
    let node_addr = node_listener.local_addr().unwrap();
    let node_ws_url = format!("ws://{node_addr}/ws/visit");

    let gateway_task = tokio::spawn({
        let node_ws_url = node_ws_url.clone();
        async move {
            let (tcp, _) = timeout(TEST_TIMEOUT, gateway_listener.accept())
                .await
                .unwrap()
                .unwrap();
            let mut ws = accept_async(tcp).await.unwrap();
            let reg = recv_json_frame(&mut ws).await;
            assert_eq!(reg["t"], "register");

            // 1. Malicious redirect to spoofed host must be ignored by the client!
            send_json_frame(
                &mut ws,
                json!({ "t": "redirect", "url": "wss://evil-kurocat.org/ws/visit" }),
            )
            .await;

            // 2. Legitimate redirect to loopback node2 must trigger clean migration
            send_json_frame(&mut ws, json!({ "t": "redirect", "url": node_ws_url })).await;
            let _ = timeout(TEST_TIMEOUT, ws.next()).await;
        }
    });

    let node_task = tokio::spawn(async move {
        let (tcp, _) = timeout(TEST_TIMEOUT, node_listener.accept())
            .await
            .unwrap()
            .unwrap();
        let mut ws = accept_async(tcp).await.unwrap();

        let reg = recv_json_frame(&mut ws).await;
        assert_eq!(reg["t"], "register");
        send_json_frame(
            &mut ws,
            json!({ "t": "registered", "uid": "KC-7K9M3P2", "onlineCount": 12 }),
        )
        .await;

        let profile = recv_json_frame(&mut ws).await;
        assert_eq!(
            profile,
            json!({ "t": "profile", "nick": "三花团子", "breed": "calico" })
        );

        let policy = recv_json_frame(&mut ws).await;
        assert_eq!(
            policy,
            json!({
                "t": "door_policy",
                "policy": "all",
                "friendUids": ["KC-9P4Q2W8"]
            })
        );

        let cancel = recv_json_frame(&mut ws).await;
        assert_eq!(
            cancel,
            json!({ "t": "knock_cancel", "targetUid": "KC-9P4Q2W8" })
        );

        let friend_req = recv_json_frame(&mut ws).await;
        assert_eq!(
            friend_req,
            json!({
                "t": "uid_friend_req",
                "targetUid": "KC-9P4Q2W8",
                "note": "加个猫友呀"
            })
        );
        send_json_frame(
            &mut ws,
            json!({
                "t": "uid_friend_incoming",
                "request": {
                    "reqId": "req-77",
                    "fromUid": "KC-9P4Q2W8",
                    "fromNick": "布偶",
                    "fromBreed": "ragdoll",
                    "note": "你好喵",
                    "createdAt": 1735000000000u64
                }
            }),
        )
        .await;

        let friend_reply = recv_json_frame(&mut ws).await;
        assert_eq!(
            friend_reply,
            json!({
                "t": "uid_friend_reply",
                "reqId": "req-77",
                "fromUid": "KC-9P4Q2W8",
                "accept": true
            })
        );

        let friend_rm = recv_json_frame(&mut ws).await;
        assert_eq!(
            friend_rm,
            json!({ "t": "uid_friend_remove", "targetUid": "KC-9P4Q2W8" })
        );
        send_json_frame(
            &mut ws,
            json!({ "t": "uid_friend_removed", "peerUid": "KC-9P4Q2W8" }),
        )
        .await;

        let _ = timeout(TEST_TIMEOUT, ws.next()).await;
    });

    let mut config = VisitClientConfig::new("KC-7K9M3P2", "小黑", "black")
        .with_ws_url(format!("ws://{gateway_addr}/ws/visit"));
    config.immediate_ping_on_register = false;

    let mut client = VisitClientHandle::connect(config).expect("spawn client");

    next_matching_event(&mut client, |e| matches!(e, VisitEvent::Registered { .. })).await;

    client
        .send(kurocat_visit::VisitCommand::UpdateProfile {
            nick: "三花团子".to_string(),
            breed: "calico".to_string(),
        })
        .unwrap();
    client
        .send(kurocat_visit::VisitCommand::UpdateDoorPolicy {
            policy: VisitDoorPolicy::All,
            friend_uids: vec!["kc-9p4q2w8".to_string()],
        })
        .unwrap();
    client
        .cancel_knock("7p4q2w8".replacen('7', "9", 1))
        .unwrap();
    client
        .send(kurocat_visit::VisitCommand::SendUidFriendRequest {
            target_uid: "kc-9p4q2w8".to_string(),
            note: "加个猫友呀".to_string(),
        })
        .unwrap();

    let inc_req = next_matching_event(&mut client, |e| {
        matches!(e, VisitEvent::UidFriendIncoming(_))
    })
    .await;
    if let VisitEvent::UidFriendIncoming(req) = inc_req {
        assert_eq!(req.req_id, "req-77");
        assert_eq!(req.from_uid, "KC-9P4Q2W8");
    }

    client
        .send(kurocat_visit::VisitCommand::ReplyUidFriendRequest {
            req_id: "req-77".to_string(),
            from_uid: "KC-9P4Q2W8".to_string(),
            accept: true,
        })
        .unwrap();
    client
        .send(kurocat_visit::VisitCommand::RemoveUidFriend {
            target_uid: "KC-9P4Q2W8".to_string(),
        })
        .unwrap();

    let rm_ev = next_matching_event(&mut client, |e| {
        matches!(e, VisitEvent::UidFriendRemoved { .. })
    })
    .await;
    assert_eq!(
        rm_ev,
        VisitEvent::UidFriendRemoved {
            peer_uid: "KC-9P4Q2W8".to_string()
        }
    );

    client.shutdown().await.unwrap();
    timeout(TEST_TIMEOUT, gateway_task).await.unwrap().unwrap();
    timeout(TEST_TIMEOUT, node_task).await.unwrap().unwrap();
}

#[tokio::test]
async fn queues_pending_knock_and_friend_request_while_offline_or_connecting_and_flushes_after_registered(
) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback TcpListener");
    let addr = listener.local_addr().expect("local_addr");
    let ws_url = format!("ws://{addr}/ws/visit");

    let server_task = tokio::spawn(async move {
        // Delay accept slightly so Connect + Knock + SendUidFriendRequest arrive mid-handshake
        tokio::time::sleep(Duration::from_millis(30)).await;
        let (tcp, _) = timeout(TEST_TIMEOUT, listener.accept())
            .await
            .expect("accept timeout")
            .expect("accept tcp");
        let mut ws = accept_async(tcp).await.expect("accept_async ws");

        // 1. Must receive `register` first (never knock/uid_friend_req before register!)
        let reg = recv_json_frame(&mut ws).await;
        assert_eq!(reg["t"], "register");

        // Delay `registered` slightly to exercise post-socket pre-registered queueing too
        tokio::time::sleep(Duration::from_millis(20)).await;
        send_json_frame(
            &mut ws,
            json!({
                "t": "registered",
                "uid": "KC-7K9M3P2",
                "assigned": false,
                "nick": "小黑",
                "onlineCount": 18
            }),
        )
        .await;

        // 2. Immediately after `registered`, receive queued `uid_friend_req` and `knock`!
        let friend_req = recv_json_frame(&mut ws).await;
        assert_eq!(
            friend_req,
            json!({
                "t": "uid_friend_req",
                "targetUid": "KC-9P4Q2W8",
                "note": "加个好友一起敲代码"
            })
        );

        let knock = recv_json_frame(&mut ws).await;
        assert_eq!(knock["t"], "knock");
        assert_eq!(knock["targetUid"], "KC-9P4Q2W8");
        assert_eq!(knock["mode"], "desk");
        assert_eq!(knock["appearance"]["nameTag"]["enabled"], json!(true));
        assert_eq!(knock["appearance"]["nameTag"]["name"], json!("小黑"));
        assert!(knock["appearance"]["nameTag"].get("visible").is_none());

        send_json_frame(
            &mut ws,
            json!({
                "t": "knock_sent",
                "targetUid": "KC-9P4Q2W8",
                "targetNick": "糯米"
            }),
        )
        .await;

        let _ = timeout(TEST_TIMEOUT, ws.next()).await;
    });

    let mut config = VisitClientConfig::new("KC-7K9M3P2", "小黑", "black").with_ws_url(ws_url);
    config.immediate_ping_on_register = false;

    let mut client = VisitClientHandle::spawn_offline(config).expect("spawn offline client");

    // Issue Connect + immediate SendUidFriendRequest + Knock while still Offline / Connecting!
    client
        .send(kurocat_visit::VisitCommand::Connect)
        .expect("send Connect");
    client
        .send(kurocat_visit::VisitCommand::SendUidFriendRequest {
            target_uid: "9p4q2w8".to_string(),
            note: "加个好友一起敲代码".to_string(),
        })
        .expect("send queued uid_friend_req");
    client
        .knock(
            "9p4q2w8",
            VisitHubMode::Desk,
            Some(VisitCatAppearance::from_breed("black", Some("小黑"))),
        )
        .expect("send queued knock");

    let sent_ev =
        next_matching_event(&mut client, |e| matches!(e, VisitEvent::KnockSent { .. })).await;
    assert_eq!(
        sent_ev,
        VisitEvent::KnockSent {
            target_uid: "KC-9P4Q2W8".to_string(),
            target_nick: "糯米".to_string(),
        }
    );

    client.shutdown().await.expect("clean shutdown");
    timeout(TEST_TIMEOUT, server_task)
        .await
        .expect("server timeout")
        .expect("server join");

    // Also verify connection failure clears queued knock and emits ServerError so UI never hangs
    let dead_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_addr = dead_listener.local_addr().unwrap();
    drop(dead_listener);

    let mut dead_cfg = VisitClientConfig::new("KC-7K9M3P2", "小黑", "black")
        .with_ws_url(format!("ws://{dead_addr}/ws/visit"));
    dead_cfg.reconnect_min_delay = Duration::from_millis(200);
    let mut dead_client = VisitClientHandle::spawn_offline(dead_cfg).unwrap();
    dead_client
        .send(kurocat_visit::VisitCommand::Connect)
        .unwrap();
    dead_client
        .knock("KC-9P4Q2W8", VisitHubMode::Desk, None)
        .unwrap();

    let err_ev = next_matching_event(&mut dead_client, |e| {
        matches!(e, VisitEvent::ServerError { .. })
    })
    .await;
    assert!(matches!(
        err_ev,
        VisitEvent::ServerError { ref code, .. } if code == "CONNECT_FAILED"
    ));
    dead_client.shutdown().await.unwrap();
}
