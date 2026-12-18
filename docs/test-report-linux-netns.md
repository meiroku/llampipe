# llampipe 0.1.0 Linux 模擬E2E 結果

**これは仕様書 §14.3 の実機E2E（Windows 実機ペア）ではありません。** 実機E2Eは [E2E.md](E2E.md) の手順で別途実施します。
ここでは Linux 上で実環境にできるだけ近い条件を作り、実際の `llampipe` 実行ファイル同士を TCP Simultaneous Open で接続して試験しました。

## 構成（`scripts/e2e_netns.py`）

- network namespace `lp-main`（MAIN 役 `10.34.47.48`、P2P `52001`）と `lp-worker`（Worker 役 `10.34.47.55`、P2P `51001`）を veth で直結。ルーター・リレーなし。
- 両 namespace に **ステートフルFirewall**: loopback と「自分から開始した接続の戻りパケット」（conntrack `ESTABLISHED,RELATED`）以外の Inbound TCP をすべて無応答で破棄（Windows Defender Firewall で受信規則が無い状態に相当）。
  - 最初のチェックで、通常の listen/connect による TCP 接続が実際に遮断されることを確認しています。つまり、接続できるのは両端が同時に connect した場合だけです。
- Worker 側で `ggml-rpc-server`（または echo server）を `127.0.0.1:50052` で起動し、MAIN 側から `127.0.0.1:50050` を使用。
- llama.cpp: commit `0e66cad`（CPU ビルド、`GGML_RPC=ON`）、モデル `stories260K.gguf`（1.2 MB）。

## 実行環境

- Linux 6.18.44-fc-v2836、iptables v1.8.10 (nf_tables)、Python 3.13.18
- llampipe: release ビルド（Linux x86_64）、`cargo build --release`
- 実施日: 2026-12-18（不具合修正後に再実施）

## 結果: 19/19 合格

| Result | Check | Detail |
|---|---|---|
| PASS | emulation: inbound TCP to a listening port is blocked by the firewall | blocked: TimeoutError |
| PASS | startup: worker first, other side 5s later -> both [READY] | 0.1s after second start |
| PASS | data: 1 bytes echoed through the tunnel, sha256 verified | OK sent=1 received=1 seconds=0.00 MBps=0.0 |
| PASS | data: 1000 bytes echoed through the tunnel, sha256 verified | OK sent=1000 received=1000 seconds=0.00 MBps=3.5 |
| PASS | data: 1048576 bytes echoed through the tunnel, sha256 verified | OK sent=1048576 received=1048576 seconds=0.00 MBps=863.7 |
| PASS | data: 67108864 bytes echoed through the tunnel, sha256 verified | OK sent=67108864 received=67108864 seconds=0.11 MBps=1194.9 |
| PASS | data: all sessions used the same P2P connection | P2P connects in this run: 1 |
| PASS | llama.cpp: --list-devices shows the worker's device through the tunnel | RPC0: 127.0.0.1:50050 (16087 MiB, 16087 MiB free) |
| PASS | llama.cpp run 1: model load + generation via --rpc 127.0.0.1:50050 | exit=0 0.1s, 18 RPC sessions, 1954378 bytes MAIN->worker (model 1185376 bytes), output='Once upon a time, there was a little girl named Lily. She loved to play outside ' |
| PASS | llama.cpp run 2: model load + generation via --rpc 127.0.0.1:50050 | exit=0 0.1s, 18 RPC sessions, 1954378 bytes MAIN->worker (model 1185376 bytes), output='Once upon a time, there was a little girl named Lily. She loved to play outside ' |
| PASS | llama.cpp: every RPC connection went through the same P2P connection | 36 tunnel sessions, 36 connections accepted by ggml-rpc-server, 0 P2P reconnects |
| PASS | restart: worker killed and restarted -> reconnect and data OK | 0.6s to READY; OK sent=1048576 received=1048576 seconds=0.00 MBps=819.5 |
| PASS | restart: server killed and restarted -> reconnect and data OK | 0.6s to READY; OK sent=1048576 received=1048576 seconds=0.00 MBps=741.0 |
| PASS | network blip: link dropped for 5s while idle -> same P2P connection keeps working | OK sent=1048576 received=1048576 seconds=0.00 MBps=694.2 |
| PASS | network outage: link dropped for ~40s -> keepalive detects loss, reconnect after restore | loss detected=True; READY 1.0s after restore; OK sent=1048576 received=1048576 seconds=0.00 MBps=895.7 |
| PASS | Ctrl+C: both processes exit with code 0 | exit codes [0, 0] |
| PASS | startup: server first, other side 5s later -> both [READY] | 0.1s after second start |
| PASS | port conflict: P2P port held by another socket -> 'address already in use', no socket reuse, connects once released | READY 1.5s after release |
| PASS | trials: 20 cold starts in alternating order | 20/20 succeeded; time to READY after second start: min 0.1s / avg 0.3s / max 1.1s |

## 補足

- llama.cpp は1回の実行で 18 本の短い RPC 接続を順番に張りました。llampipe はすべてを同じ P2P 接続上のセッションとして処理し、ggml-rpc-server が受け付けた接続数とトンネルのセッション数が一致しています。MAIN→Worker の転送量（約 1.95 MB）はモデルサイズ（1.19 MB）を上回っており、重みがトンネル経由で Worker にアップロードされたことを示しています。
- 「network outage」では、リンクを全断したまま TCP keepalive（無通信10秒後、3秒間隔）で両端が切断を検出し、リンク復旧後 1 秒以内に再接続しました。5 秒の瞬断では切断されず、同じ接続をそのまま使えました。
- 「port conflict」では、別のソケットが P2P ポートを bind している間は `local bind failed: address already in use` を表示して再試行を続け（ポートの横取りはしない）、解放後に接続しました。
- **この試験で見つかり修正した不具合:** GitHub Actions 上の実行で、長時間断の後に MAIN 側が `local bind failed: address already in use` を繰り返し、プロセスを再起動しても約40秒接続できないことがありました。原因は、ハンドシェイク途中で接続タイムアウト（3秒）に達した試行のソケットを通常クローズしていたことです。カーネル内で接続が進んでいたソケットが FIN_WAIT / TIME_WAIT として固定ポートを占有していました。`SO_LINGER=0` を `connect()` の前に設定するよう修正し、再現する unit test（`p2p::tests::dropped_socket_frees_the_fixed_port_immediately`）を追加しました。
- 「server first」の起動は、このコンテナでは 0.1 秒でしたが、GitHub Actions 上では修正後も 5〜10 秒かかることがあります。ログでは bind エラーはなく、後から起動した側の SYN が数秒間相手側の Firewall で破棄され、数回目の試行で成立しています。直前の試験で同じアドレス・ポートの組の接続を RST で閉じた直後に起きるため、Linux conntrack が直前の接続の状態（CLOSE、約10秒）を保持していることが原因と考えられます（模擬環境側の挙動で、未確定）。llampipe は再試行で自動的に回復しています。
- Firewall の無い Linux loopback では、まだ接続を試行していない側の OS が即座に RST を返すため、Simultaneous Open は両プロセスをほぼ同時に起動したときしか成立しません。この構成で試験しているのはそのためです。

## 参考: Windows（GitHub Actions `windows-latest`）での smoke test

`scripts/windows-smoke.ps1` を実際の Windows 上で実行し、Windows の TCP スタックでも Simultaneous Open が成立することを確認しました（1台・loopback、実機ペアの代わりではありません）。

- worker を先に起動し、3 秒後に server を起動 → server 起動から 0.3 秒で両端 `[READY]`（worker 側ログ: `P2P connected ... after 2 attempt(s), 3.0 s`）
- 1 B / 1000 B / 1 MiB / 8 MiB の echo 転送がすべて一致し、すべて同じ P2P 接続で処理
- `cargo test`（unit 38、CLI 6、integration 9）合格。`dumpbin /dependents` の結果は `ws2_32.dll`、`kernel32.dll`、`api-ms-win-core-synch-l1-2-0.dll`、`ntdll.dll`、`bcryptprimitives.dll` のみ

