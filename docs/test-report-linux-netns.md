# llampipe Linux 模擬E2E 結果

**これは仕様書 §14.3 の実機E2E（Windows 実機ペア）ではありません。** 実機E2Eは [E2E.md](E2E.md) の手順で別途実施します。
ここでは Linux 上で実環境にできるだけ近い条件を作り、実際の `llampipe` 実行ファイル同士を TCP Simultaneous Open で接続して試験しました。

## 構成（`scripts/e2e_netns.py`）

- network namespace `lp-main`（MAIN 役 `10.34.47.48`）、`lp-worker`（Worker 役 `10.34.47.55`）、`lp-worker2`（2台目の Worker 役 `10.34.47.56`、0.2.0 の複数 Worker 試験用）を、namespace `lp-lan` 内のブリッジで同じ L2 セグメントにつないでいます。ルーター・リレーなし。
- 各 namespace に **ステートフルFirewall**: loopback と「自分から開始した接続の戻りパケット」（conntrack `ESTABLISHED,RELATED`）以外の Inbound TCP をすべて無応答で破棄（Windows Defender Firewall で受信規則が無い状態に相当）。
  - 最初のチェックで、通常の listen/connect による TCP 接続が実際に遮断されることを確認しています。つまり、接続できるのは両端が同時に connect した場合だけです。
- 0.1.0 の形のCLI（P2P `52001` / `51001`）で、Worker 側の `ggml-rpc-server`（または echo server）`127.0.0.1:50052` と MAIN 側の `127.0.0.1:50050` を使う試験と、0.2.0 の試験（短縮形、Worker 2台、`--rpc-server`）を行います。
- llama.cpp: `b13449`（commit `0e66cad`、CPU ビルド、`GGML_RPC=ON`）、モデル `stories260K.gguf`（1.2 MB）。

## 実行環境

- Linux 6.18.44-fc-v2836、iptables v1.8.10 (nf_tables)、Python 3.13.18
- llampipe 0.2.0: release ビルド（Linux x86_64）、`cargo build --release`
- 実施日: 2026-12-18

## 結果: 27/27 合格（llampipe 0.2.0）

| Result | Check | Detail |
|---|---|---|
| PASS | emulation: inbound TCP to a listening port is blocked by the firewall | blocked: TimeoutError |
| PASS | startup: worker first, other side 5s later -> both [READY] | 0.1s after second start |
| PASS | data: 1 bytes echoed through the tunnel, sha256 verified | OK sent=1 received=1 seconds=0.00 MBps=0.0 |
| PASS | data: 1000 bytes echoed through the tunnel, sha256 verified | OK sent=1000 received=1000 seconds=0.00 MBps=2.7 |
| PASS | data: 1048576 bytes echoed through the tunnel, sha256 verified | OK sent=1048576 received=1048576 seconds=0.00 MBps=723.7 |
| PASS | data: 67108864 bytes echoed through the tunnel, sha256 verified | OK sent=67108864 received=67108864 seconds=0.09 MBps=1559.4 |
| PASS | data: all sessions used the same P2P connection | P2P connects in this run: 1 |
| PASS | llama.cpp: --list-devices shows the worker's device through the tunnel | RPC0: 127.0.0.1:50050 (16087 MiB, 16087 MiB free) |
| PASS | llama.cpp run 1: model load + generation via --rpc 127.0.0.1:50050 | exit=0 0.1s, 18 RPC sessions, 1954378 bytes MAIN->worker (model 1185376 bytes), output='Once upon a time, there was a little girl named Lily. She loved to play outside ' |
| PASS | llama.cpp run 2: model load + generation via --rpc 127.0.0.1:50050 | exit=0 0.1s, 18 RPC sessions, 1954378 bytes MAIN->worker (model 1185376 bytes), output='Once upon a time, there was a little girl named Lily. She loved to play outside ' |
| PASS | llama.cpp: every RPC connection went through the same P2P connection | 36 tunnel sessions, 36 connections accepted by ggml-rpc-server, 0 P2P reconnects |
| PASS | restart: worker killed and restarted -> reconnect and data OK | 0.6s to READY; OK sent=1048576 received=1048576 seconds=0.00 MBps=792.5 |
| PASS | restart: server killed and restarted -> reconnect and data OK | 0.6s to READY; OK sent=1048576 received=1048576 seconds=0.00 MBps=1174.8 |
| PASS | network blip: link dropped for 5s while idle -> same P2P connection keeps working | OK sent=1048576 received=1048576 seconds=0.00 MBps=1045.5 |
| PASS | network outage: link dropped for ~40s -> keepalive detects loss, reconnect after restore | loss detected=True; READY 1.1s after restore; OK sent=1048576 received=1048576 seconds=0.00 MBps=540.3 |
| PASS | Ctrl+C: both processes exit with code 0 | exit codes [0, 0] |
| PASS | startup: server first, other side 5s later -> both [READY] | 0.1s after second start |
| PASS | port conflict: P2P port held by another socket -> 'address already in use', no socket reuse, connects once released | READY 1.5s after release |
| PASS | 0.2.0 short CLI: `worker 10.34.47.48` + `server 10.34.47.55` -> local IPs auto-detected, ports 51001/52055 derived on both sides, data OK | derived=True; OK sent=1048576 received=1048576 seconds=0.00 MBps=780.1 |
| PASS | 0.2.0 multi-worker: `server 10.34.47.55 10.34.47.56` -> both tunnels [READY] in one process | 0.1s |
| PASS | 0.2.0 multi-worker: llama.cpp --list-devices shows both workers | RPC0: 127.0.0.1:50050 (16087 MiB, 16087 MiB free); RPC1: 127.0.0.1:50051 (16087 MiB, 16087 MiB free) |
| PASS | 0.2.0 multi-worker: llama.cpp generation split over both workers (--rpc 127.0.0.1:50050,127.0.0.1:50051) | exit=0 0.1s output='Once upon a time, there was a little girl named Lily. She lo'; RPC sessions per worker [21, 22] |
| PASS | 0.2.0 multi-worker: worker2 killed -> server reports 1 of 2, worker1 stays connected, worker2 rejoins after restart | lost=True worker1 untouched=True rejoined=True |
| PASS | 0.2.0 --rpc-server: worker starts the real ggml-rpc-server, llama.cpp generation through it | exit=0 0.1s output='Once upon a time, there was a little girl named Lily. She lo' |
| PASS | 0.2.0 --rpc-server: ggml-rpc-server killed -> restarted by llampipe, generation works again | pid 7695; exit=0 0.1s output='Once upon a time, there was a little girl named Lily. She lo' |
| PASS | 0.2.0 --rpc-server: Ctrl+C on llampipe also ends ggml-rpc-server | exit code 0, child 7719 gone=True |
| PASS | trials: 20 cold starts in alternating order | 20/20 succeeded; time to READY after second start: min 0.1s / avg 0.2s / max 0.6s |

GitHub Actions（`ubuntu-latest`）でも、llama.cpp 公式リリース `b13435` の Ubuntu x64 版（`llama-b13435-bin-ubuntu-x64.tar.gz`）を使って同じ試験を実行し、27/27 合格しました（trials は 10 回）。

## 補足

0.2.0 の試験について:

- **短縮形**: Worker は `llampipe worker 10.34.47.48`、MAIN は `llampipe server 10.34.47.55` だけで起動しました。両端が自分のIPを経路から推定し、両端で同じポートの組（Worker `51001`、MAIN `52055`）を計算して接続しました。
- **Worker 2台**: 1つの `llampipe server 10.34.47.55 10.34.47.56` で両方に接続し、`llama-completion --rpc 127.0.0.1:50050,127.0.0.1:50051 --list-devices` に `RPC0` と `RPC1` が表示されました。推論ではモデルが2台に分割され、両方の Worker で RPC セッションが処理されました（21 / 22 セッション）。Worker 2 を強制終了すると server は `1 of 2 workers connected` を表示し、Worker 1 の接続は切れず、Worker 2 の再起動後に `all 2 workers connected` に戻りました。
- **`--rpc-server`**: Worker は `--rpc-server=<llama.cpp の bin フォルダー>` で実際の `ggml-rpc-server` を起動し、推論が成功しました。`ggml-rpc-server` を SIGKILL すると llampipe が再起動し、再び推論が成功しました。llampipe に Ctrl+C（SIGINT を llampipe のプロセスだけに送信）すると、`ggml-rpc-server` も終了しました。

0.1.0 から続く試験について:

- llama.cpp は1回の実行で 18 本の短い RPC 接続を順番に張りました。llampipe はすべてを同じ P2P 接続上のセッションとして処理し、ggml-rpc-server が受け付けた接続数とトンネルのセッション数が一致しています。MAIN→Worker の転送量（約 1.95 MB）はモデルサイズ（1.19 MB）を上回っており、重みがトンネル経由で Worker にアップロードされたことを示しています。
- 「network outage」では、リンクを全断したまま TCP keepalive（無通信10秒後、3秒間隔）で両端が切断を検出し、リンク復旧後 1 秒以内に再接続しました。5 秒の瞬断では切断されず、同じ接続をそのまま使えました。
- 「port conflict」では、別のソケットが P2P ポートを bind している間は `local bind failed: address already in use` を表示して再試行を続け（ポートの横取りはしない）、解放後に接続しました。
- **この試験で見つかり修正した不具合:** GitHub Actions 上の実行で、長時間断の後に MAIN 側が `local bind failed: address already in use` を繰り返し、プロセスを再起動しても約40秒接続できないことがありました。原因は、ハンドシェイク途中で接続タイムアウト（3秒）に達した試行のソケットを通常クローズしていたことです。カーネル内で接続が進んでいたソケットが FIN_WAIT / TIME_WAIT として固定ポートを占有していました。`SO_LINGER=0` を `connect()` の前に設定するよう修正し、再現する unit test（`p2p::tests::dropped_socket_frees_the_fixed_port_immediately`）を追加しました。
- 「server first」の起動は、このコンテナでは 0.1 秒でしたが、GitHub Actions 上では修正後も 5〜10 秒かかることがあります。ログでは bind エラーはなく、後から起動した側の SYN が数秒間相手側の Firewall で破棄され、数回目の試行で成立しています。直前の試験で同じアドレス・ポートの組の接続を RST で閉じた直後に起きるため、Linux conntrack が直前の接続の状態（CLOSE、約10秒）を保持していることが原因と考えられます（模擬環境側の挙動で、未確定）。llampipe は再試行で自動的に回復しています。
- GitHub Actions 上の1回の実行で、0.2.0 の Worker 2台の試験の Worker 1 側（`10.34.47.48:52055` ↔ `10.34.47.55:51001`）が 60 秒以上つながらないことがありました。両端とも SYN が届かず `connect timeout` を繰り返していました。直前の短縮形の試験が同じアドレス・ポートの組を使い、その1秒以内に強制終了されていました。MAIN 側 namespace の conntrack に、強制終了された server の最後の再接続 SYN による SYN_SENT（約120秒）が残っていたと考えられます。新しい試行のたびに、その古い状態が更新され続けていた可能性があります。このコンテナでは同じ手順を8回繰り返しても再現せず、原因は確定していません（カーネルの版による conntrack の挙動差と推定）。試験は互いに独立させるため、0.2.0 の各試験の開始時に各 namespace の conntrack を消去するようにしました（`conntrack` が無ければ12秒待機）。同じポートの組で停止直後に再起動する場合の確認は、別の試験（restart、trials）で引き続き行っています。実機で両端を停止直後に再起動してつながらない場合は、両端を止めて2分ほど待ってから起動し直してください。
- Firewall の無い Linux loopback では、まだ接続を試行していない側の OS が即座に RST を返すため、Simultaneous Open は両プロセスをほぼ同時に起動したときしか成立しません。この構成で試験しているのはそのためです。

## 参考: Windows（GitHub Actions `windows-latest`）での llama.cpp 公式版による `--rpc-server` の確認（0.2.0）

`scripts/windows-llama.ps1` を実際の Windows 上で、llama.cpp 公式リリース `b13435` の Windows CPU x64 版（`llama-b13435-bin-win-cpu-x64.zip`）を使って実行しました（1台・loopback、実機ペアの代わりではありません）。

| 確認 | 結果 |
|---|---|
| `ggml-rpc-server.exe` を DLL なしで別フォルダーにコピーして `--rpc-server` | **単体では動かない**ことを確認。`ggml-rpc-server.exe` は `ggml.dll`、`ggml-base.dll`、VC++ ランタイム（`MSVCP140.dll`、`VCRUNTIME140.dll`、`api-ms-win-crt-*`）をインポートしており、`exit code 0xC0000135`（STATUS_DLL_NOT_FOUND）で終了。llampipe は再起動を繰り返さず、対処を表示して終了コード 1 で終了 |
| llama.cpp のフォルダーに `llampipe.exe` を置いて `worker 127.0.0.1 --rpc-server` + `server 127.0.0.1` | 公式の `ggml-rpc-server.exe` が起動（`ggml-rpc.dll` と CPU バックエンド `ggml-cpu-*.dll` を実行時に読み込み）、両端 `[READY]` |
| `llama-completion --rpc 127.0.0.1:50050 --list-devices` | `RPC0: 127.0.0.1:50050 (16378 MiB, 13659 MiB free)` |
| `llama-completion -m stories260K.gguf --rpc 127.0.0.1:50050 -ngl 99` | 終了コード 0、18 RPC セッション、MAIN→Worker 1,954,378 byte（モデル 1,185,376 byte） |
| `llama-bench --rpc 127.0.0.1:50050 -ngl 99 -p 32 -n 16` | backend `RPC` で pp32 25408.92 t/s、tg16 1523.45 t/s |
| `ggml-rpc-server.exe` を強制終了 | llampipe が 1 秒後に再起動し、再び推論が成功 |
| `llampipe.exe` を強制終了（TerminateProcess） | `ggml-rpc-server.exe` も終了（Job Object） |

Windows 版の `llama-completion` は、出力をリダイレクトしたとき生成テキストが出力されないことがありました（非同期ログが終了時に書き出されない。終了コードは 0、トンネルの転送量は Linux と同じ）。そのため、生成の確認は終了コードとトンネルの転送量で判定し、`llama-bench` の結果で RPC デバイス上での処理を確認しています。

## 参考: Windows（GitHub Actions `windows-latest`）での smoke test

`scripts/windows-smoke.ps1` を実際の Windows 上で実行し、Windows の TCP スタックでも Simultaneous Open が成立することを確認しました（1台・loopback、実機ペアの代わりではありません）。

- worker を先に起動し、3 秒後に server を起動 → server 起動から 0.3 秒で両端 `[READY]`（worker 側ログ: `P2P connected ... after 2 attempt(s), 3.0 s`）
- 1 B / 1000 B / 1 MiB / 8 MiB の echo 転送がすべて一致し、すべて同じ P2P 接続で処理
- `cargo test` 合格（0.1.0 時点: unit 38、CLI 6、integration 9）。`dumpbin /dependents` の結果は `ws2_32.dll`、`kernel32.dll`、`api-ms-win-core-synch-l1-2-0.dll`、`ntdll.dll`、`bcryptprimitives.dll` のみ

