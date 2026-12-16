use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use teamai_core::integration::{Channel, ChannelKind};
use teamai_service::{Team, TeamConfig};

#[tokio::test]
async fn 出站推送失败会自动重试() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_in_server = Arc::clone(&hits);
    let server = std::thread::spawn(move || {
        for attempt in 0..2 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut buf = [0u8; 8192];
            let _ = stream.read(&mut buf);
            hits_in_server.fetch_add(1, Ordering::SeqCst);
            let response: &[u8] = if attempt == 0 {
                b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            } else {
                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
            };
            let _ = stream.write_all(response);
            let _ = stream.flush();
        }
    });

    let dir = std::env::temp_dir().join(format!(
        "teamai-notify-retry-{}-{}",
        std::process::id(),
        teamai_core::time::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let team = Team::bootstrap(
        dir.join("t.db"),
        TeamConfig {
            repo: dir.clone(),
            worktree_root: dir.join("worktrees"),
            ..Default::default()
        },
    )
    .unwrap();
    let mut channel = Channel::new(team.workspace().id, ChannelKind::Webhook, "重试渠道");
    channel.room = Some(format!("http://{addr}/hook"));
    channel.enabled = true;
    channel.config = serde_json::json!({"secret": "notify-secret"});
    let channel = team.create_channel(channel).unwrap();

    team.notify_channel(channel.id, "第一次失败第二次成功")
        .await
        .unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    server.join().unwrap();
}
