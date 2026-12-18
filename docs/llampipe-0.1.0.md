# llampipe 0.1.0 — 仕様・実装・運用手順

- **アプリ名:** `llampipe`
- **バージョン:** `0.1.0`
- **目的:** llama.cpp の `ggml-rpc-server` に、Outbound-only 環境から接続するための小さな TCP トンネル
- **初回対象:** Windows 10/11 x64
- **配布形態:** ポータブルな単一 `llampipe.exe`
- **実装言語:** Rust
- **プロジェクトライセンス方針:** Apache-2.0
- **文書:** 仕様書と運用手順をこの1ファイルに集約

> **実装方針:** 機能を増やすより、ユーザーが実際に成功した環境で確実に動くことを優先する。v0.1.0 は IPv4/TCP、2台間、1 Workerプロセスにつき1トンネルに絞る。

---

## 1. 目的と完成イメージ

MAIN PC から GPU Worker PC への TCP Inbound が許可されていなくても、両PCが同時に TCP 接続を開始する **TCP Simultaneous Open** を利用し、直接トンネルを確立する。

- VPS、STUN、TURN、中央サーバー、VPNドライバ、仮想NICは使わない。
- 管理者権限を要求しない。Firewall、レジストリ、ルーティング、NIC設定を変更しない。
- Worker側の `ggml-rpc-server` は `127.0.0.1` に閉じたままにする。
- MAIN側に `127.0.0.1:50050` のローカル入口を提供する。
- llama.cpp からは通常の RPC サーバーとして見える。
- 既存のトンネルツールとのワイヤー互換性は持たせない。他プロジェクトのコード、コード断片、独自メッセージ形式はコピーしない。

```text
MAIN PC                                      GPU Worker PC
llama-cli                                    ggml-rpc-server
   |                                                ^
   | --rpc 127.0.0.1:50050                          | 127.0.0.1:50052
   v                                                |
127.0.0.1:50050                              llampipe worker
llampipe server  <===== direct TCP =====>  TCP simultaneous open
   |                 framed tunnel                  ^
   +---- local frontend                             |
          P2P socket: 10.34.47.48:52001 <-> 10.34.47.55:51001
```

`server` は MAIN 側のローカル入口を作る役割名であり、P2Pポートで受動 `listen()` するという意味ではない。P2P接続そのものは、ServerとWorkerの両方が `bind()` 後に `connect()` して確立する。

## 2. 成功条件と保証範囲

この方式は、両端のOS・Firewall・ネットワーク機器が TCP Simultaneous Open のパケット交換を通す場合に成立する。TCP標準は同時接続開始を規定しているが、組織のACLやEndpoint Security製品が相手からのSYNを明示的に破棄する環境まで突破できるわけではない。

今回の実環境では、既存のTCP hole punchingツールにより、次の2台間でこの接続方式が成立した実績がある。llampipeは同じネットワーク条件を最優先の受入環境とする。

| 役割 | IPv4 | P2Pポート | ローカルRPC関連 |
|---|---|---:|---|
| MAIN | `10.34.47.48` | `52001` | `127.0.0.1:50050` |
| Worker 1 | `10.34.47.55` | `51001` | `127.0.0.1:50052` |

**重要:** VPSもリレーも使わず、両端のInboundパケットをネットワークが完全に遮断する場合、P2P TCP接続を成立させる方法はない。したがって「どのネットワークでも絶対に動く」とは保証しない。v0.1.0のリリース条件は、上記実環境で後述のE2E試験を通過すること。

## 3. v0.1.0 の範囲

### 実装する

- Windows 10/11 x64、IPv4、TCP
- 固定された相手IP/ポート間のTCP Simultaneous Open
- 起動時の接続リトライ
- llampipe独自の短い接続ハンドシェイク
- MAINのloopback TCP入口からWorkerのloopback RPC先への双方向転送
- 片方向FINを保持するデータ転送
- トンネル切断後の再接続
- 1プロセスにつき1 Worker、同時データセッションは1本
- コンソール上の状態表示と、原因の分かるエラー

### 実装しない

- UDP / KCP / QUIC、STUN / TURN / ICE
- VPS、中央シグナリング、リレー
- LAN自動探索、mDNS、ブロードキャスト
- 暗号化、認証、ユーザー管理
- GUI、設定ファイル、インストーラー、Windowsサービス
- VPN、仮想NIC、Firewallルール変更
- GPU検出、モデル分割、推論スケジューリング
- SOCKS、汎用プロキシ、任意ポート公開
- 1プロセスからの複数Worker管理

## 4. ポータブル要件

配布物は `llampipe.exe` 1個。実行前のインストール作業は不要。

- 実行ファイルを任意のフォルダーに置いて起動できる。
- 管理者権限なしで起動できる。
- レジストリ、サービス、タスクスケジューラ、PATH、環境変数を変更しない。
- 実行時に設定ファイルやログファイルを必須生成しない。ログは標準出力・標準エラーのみ。
- 外部DLLを同梱しない単一EXEを目標とする。Windows標準システムDLLへの依存は許容する。
- MSVCランタイム依存を避けるため、Releaseビルドでは `+crt-static` を指定する。最終EXEの依存DLLを検査し、VC++ Redistributableの追加インストールが不要であることを確認する。

## 5. CLI仕様

コマンドは `server` と `worker` の2つだけ。全オプションを名前付きにし、値の取り違えを防ぐ。

```text
llampipe --version
llampipe --help
llampipe server --help
llampipe worker --help
```

### 5.1 MAIN側

```powershell
llampipe.exe server `
  --bind 10.34.47.48:52001 `
  --peer 10.34.47.55:51001 `
  --listen 127.0.0.1:50050
```

| オプション | 必須 | 既定値 | 意味 |
|---|---:|---|---|
| `--bind IP:PORT` | 必須 | — | P2P接続で使用するMAIN側の送信元IPv4・ポート |
| `--peer IP:PORT` | 必須 | — | Worker側のP2P endpoint |
| `--listen IP:PORT` | 任意 | `127.0.0.1:50050` | llama.cppが接続するローカル入口。loopback以外は拒否 |
| `--retry-ms N` | 任意 | `500` | P2P接続失敗後の再試行間隔 |
| `-v`, `--verbose` | 任意 | OFF | 接続試行・切断理由の詳細表示 |

### 5.2 GPU Worker側

```powershell
llampipe.exe worker `
  --bind 10.34.47.55:51001 `
  --peer 10.34.47.48:52001 `
  --target 127.0.0.1:50052
```

| オプション | 必須 | 既定値 | 意味 |
|---|---:|---|---|
| `--bind IP:PORT` | 必須 | — | P2P接続で使用するWorker側の送信元IPv4・ポート |
| `--peer IP:PORT` | 必須 | — | MAIN側のP2P endpoint |
| `--target IP:PORT` | 任意 | `127.0.0.1:50052` | Worker内の `ggml-rpc-server`。v0.1.0ではloopbackのみ許可 |
| `--retry-ms N` | 任意 | `500` | P2P接続失敗後の再試行間隔 |
| `-v`, `--verbose` | 任意 | OFF | 接続試行・切断理由の詳細表示 |

### 5.3 入力検証

- v0.1.0はIPv4のみ。IPv6、ホスト名、DNS名は受け付けない。
- `--bind` はそのPCの有効なNICに実在するIPv4アドレスでなければならない。`0.0.0.0` は拒否する。
- `--peer` は相手PCの具体的なIPv4アドレスを指定する。
- ポートは `1..=65535`。
- `--bind` と `--peer` が同一endpointなら起動エラー。
- `server --listen` と `worker --target` は `127.0.0.1` または `::1` のloopbackに限定する。v0.1.0ではIPv4のみなので実際の既定値は `127.0.0.1`。
- 不正な値は接続試行を始める前に、該当オプション名を含むエラーで終了する。

## 6. 接続方式

### 6.1 TCP Simultaneous Open

両端は次の手順を同時に実行する。

1. IPv4 TCP socketを作成。
2. 自分側の `--bind` にbind。
3. 相手の `--peer` にconnect。
4. connect成功後にllampipeハンドシェイクへ進む。

P2P endpointで `listen()` / `accept()` は行わない。`TcpStream::connect(peer)` だけでOSに送信元ポートを自動選択させてはならない。必ず `TcpSocket` 等で先にローカルendpointへbindする。

疑似コード:

```rust
loop {
    let socket = TcpSocket::new_v4()?;
    socket.bind(local_endpoint)?;

    match timeout(CONNECT_TIMEOUT, socket.connect(peer_endpoint)).await {
        Ok(Ok(stream)) => return stream,
        Ok(Err(err)) => log_and_retry(err),
        Err(_) => log_and_retry("connect timeout"),
    }

    sleep(retry_interval).await;
}
```

実装上の必須事項:

- 同時接続を成立させるため、両プロセスとも同じ時間帯に起動し、両側が繰り返しconnectを試す。
- 既定の接続タイムアウトは `3000 ms`、再試行間隔は `500 ms`。
- 失敗したsocketは破棄し、試行ごとに新しいsocketを作成する。
- `SO_REUSEADDR` を安易に有効化しない。Windowsでは使用中ポートへの強制bindが別socketとの競合やsocket hijackingにつながるため。
- `AddrInUse` は「ポート使用中またはTIME_WAITの可能性」として表示し、socketを再生成して再試行する。
- `AddrNotAvailable` は指定した `--bind` が現在のNICに存在しない可能性を示すエラーとして表示する。
- 接続を確立したら `TCP_NODELAY` を有効にする。
- 接続確立後に双方が同じポートを使う。ランダムな送信元ポートに変更してはならない。

### 6.2 接続ハンドシェイク

TCP接続直後に、両端が固定長12 byteのHELLOを送信し、その後12 byteを受信する。双方が先に送信するため、片側だけが受信待ちになってデッドロックしない。

| Offset | Size | フィールド | 値 |
|---:|---:|---|---|
| 0 | 8 | magic | ASCII `LLMPIPE1` |
| 8 | 2 | version | Big Endian `0x0001` |
| 10 | 1 | role | Server=`0x01`、Worker=`0x02` |
| 11 | 1 | reserved | `0x00` |

受信側はmagic、version、期待する相手role、reservedを検証する。不一致または5秒以内に完了しない場合は接続を閉じ、理由をログに出して再接続する。

このHELLOはプロトコルの誤接続防止用であり、暗号学的認証ではない。

### 6.3 タイムアウト

- TCP connect: 1試行あたり `3000 ms`。
- HELLO: `5000 ms`。
- `OPEN` から `OPEN_OK` / `OPEN_ERR` まで: `5000 ms`。
- データセッション中に固定の総時間制限は設けない。長時間のモデルロード・推論を途中で切らない。
- タイムアウトしたTCP socketは破棄し、新しいsocketで再試行する。

## 7. トンネルデータプロトコル

P2P TCP接続を長時間維持し、llama.cpp側のローカルTCP接続ごとにデータセッションを開始・終了する。生のTCP接続を1回使い切って毎回P2P接続し直す設計にはしない。これにより、通常の推論終了後もP2P接続を維持でき、毎回のTCP Hole Punchingを避けられる。

### 7.1 フレーム形式

すべての制御・データフレームは次の5 byteヘッダーを持つ。

| Offset | Size | 内容 |
|---:|---:|---|
| 0 | 1 | frame type |
| 1 | 4 | payload length、Big Endian u32 |
| 5 | N | payload |

`DATA` の最大payloadは `65536 byte`。それを超える長さ、未知のframe type、制御フレームの不正なpayload lengthを受け取った場合はプロトコルエラーとしてP2P接続を閉じる。

| Type | 値 | 方向 | payload |
|---|---:|---|---|
| `OPEN` | `0x01` | Server → Worker | なし |
| `OPEN_OK` | `0x02` | Worker → Server | なし |
| `OPEN_ERR` | `0x03` | Worker → Server | 1 byteのエラーコード |
| `DATA` | `0x10` | 双方向 | 1〜65536 byte |
| `FIN` | `0x11` | 双方向 | なし |

### 7.2 1セッションの手順

1. Serverが `--listen` で受けたローカルTCP接続を1本受け付ける。
2. ServerはWorkerへ `OPEN` を送る。
3. Workerは `--target`（通常 `127.0.0.1:50052`）へTCP接続する。
4. 接続成功ならWorkerは `OPEN_OK` を返す。失敗なら `OPEN_ERR` を返し、理由をWorker側に表示する。
5. `OPEN_OK` 後、両側はローカルTCPとP2P TCPの間で `DATA` フレームを双方向転送する。
6. ローカルTCPからEOFを受けた側は、相手方向へ `FIN` を送る。受信側は対応するローカルTCPのwrite halfだけをshutdownする。
7. 双方向のFINが完了したら、Worker側のRPC接続を閉じ、両端はP2P接続を維持したまま次のセッション待ちに戻る。

これによりTCPのhalf-closeを保持し、RPCプロトコルのバイト列・順序を変更せずに転送できる。TCPパケット境界は保持しない（TCPはbyte streamとして扱う）。圧縮、暗号化、RPCメッセージ解釈は行わない。

### 7.3 同時接続数

v0.1.0では1 Workerにつき同時データセッション1本。複数のローカル接続が同時に来た場合、Serverは1本ずつ処理し、後続はOSのTCP accept backlogで待機させる。アプリケーションレベルの多重化、ストリームID、複数Workerの統合管理は実装しない。

## 8. プロセスの動作

### Server

1. `--listen` をbindし、loopbackで待ち受けを開始。
2. P2P socketを `bind(--bind)` → `connect(--peer)` して接続を試行。
3. HELLOを相互検証。
4. `[READY]` を表示。
5. ローカル接続をacceptし、`OPEN` / `OPEN_OK` の後にデータ転送。
6. セッション終了後は次のローカル接続を待つ。
7. P2Pが切断した場合はP2P再接続に戻る。ローカルlistenerは維持する。

### Worker

1. `--bind` → `--peer` でP2P接続を試行。
2. HELLOを相互検証。
3. `[READY]` を表示し、`OPEN` を待つ。
4. `OPEN` 受信後に `--target` へ接続。
5. 接続成功なら `OPEN_OK` を返し、双方向転送。
6. セッション終了後はRPC接続を閉じ、次の `OPEN` を待つ。
7. P2Pが切断した場合はP2P再接続に戻る。

Workerは `ggml-rpc-server` を自動起動しない。RPC serverは別プロセスとして先に起動する。

## 9. Rust実装方針

### 9.1 依存関係

実行時の直接依存は最小限にする。

- `tokio`: TCP、async I/O、タイムアウト、Ctrl+C処理。
- `clap`（derive）: CLI解析とhelp。

独自のログ基盤、設定ファイル、シリアライズframework、暗号ライブラリ、multiplexerは追加しない。ログは `println!` / `eprintln!` で十分。依存crateはMITまたはApache-2.0のものに限定し、`Cargo.lock` を固定する。

### 9.2 推奨構成

```text
src/
  main.rs          # entry point / exit code
  cli.rs           # server / worker arguments
  endpoint.rs      # IPv4:port parsing and validation
  p2p.rs           # bind + simultaneous connect + retry
  handshake.rs     # 12-byte HELLO
  frame.rs         # 5-byte frame header, read/write, length validation
  relay.rs         # DATA / FIN bidirectional forwarding
  server.rs        # loopback frontend and OPEN control
  worker.rs        # local RPC target and OPEN handling
```

実装ファイルを細かく分割しすぎない。1モジュールが短い場合は統合してよいが、P2P接続、フレーム処理、役割別フローは分けてテスト可能にする。

### 9.3 必須の実装品質

- `unwrap()` / `expect()` を通常のネットワーク経路で使わない。
- `read_exact` / `write_all` を使い、TCPの部分read/writeを正しく扱う。
- フレームのlength上限をread前に検証し、巨大なメモリ確保を防ぐ。
- 1方向の転送でエラーが出たら、もう一方のタスクと当該セッションを確実に終了する。
- Ctrl+Cでlistener/socket/taskを閉じ、正常終了する。
- エラーを握りつぶさない。ローカルbind失敗、P2P connect失敗、handshake失敗、RPC target失敗を別々に表示する。
- バッファは固定サイズ（64 KiB）を再利用し、セッションごとの無制限バッファ確保をしない。
- ServerのfrontendとWorkerのtargetはloopback限定。
- P2P socketの `SO_REUSEADDR` は設定しない。

## 10. 実装・ビルド

### 10.1 Cargo設定

- package名: `llampipe`
- version: `0.1.0`
- edition: `2024`
- target: `x86_64-pc-windows-msvc`

### 10.2 WindowsでのReleaseビルド

```powershell
rustup target add x86_64-pc-windows-msvc
$env:RUSTFLAGS = "-C target-feature=+crt-static"
cargo build --release --target x86_64-pc-windows-msvc
```

生成物:

```text
target\x86_64-pc-windows-msvc\release\llampipe.exe
```

ビルド後にEXEのimport DLLを確認し、VC++ Redistributableを別途要求しないことを検査する。最終的な受入確認は、Rust toolchainや開発環境の入っていないWindows PCへEXEだけをコピーして行う。

## 11. 導入・起動手順

### 11.1 配置

インストールは不要。同じ `llampipe.exe` をMAINと各Workerにコピーする。

```text
MAIN/
  llampipe.exe
  llama-cli.exe
  model.gguf

WORKER/
  llampipe.exe
  ggml-rpc-server.exe
```

### 11.2 IPアドレス確認

各PCで実行:

```powershell
ipconfig
```

使用中のEthernetまたはWi-FiアダプターのIPv4を確認する。未接続アダプター、VPN、仮想NICのIPを指定しない。

### 11.3 Workerの起動

Worker `10.34.47.55` で、まずRPC serverを起動:

```powershell
.\ggml-rpc-server.exe -H 127.0.0.1 -p 50052
```

別のPowerShellで待ち受けを確認:

```powershell
Test-NetConnection 127.0.0.1 -Port 50052
```

`TcpTestSucceeded : True` を確認したらWorkerを起動:

```powershell
.\llampipe.exe worker `
  --bind 10.34.47.55:51001 `
  --peer 10.34.47.48:52001 `
  --target 127.0.0.1:50052
```

### 11.4 MAINの起動

MAIN `10.34.47.48` で:

```powershell
.\llampipe.exe server `
  --bind 10.34.47.48:52001 `
  --peer 10.34.47.55:51001 `
  --listen 127.0.0.1:50050
```

両方のプロセスを起動する。どちらか片方だけではSimultaneous Openは成立しない。両端のログに `[READY]` が出るまでllama.cppを起動しない。

### 11.5 MAINの確認

```powershell
Get-NetTCPConnection -LocalPort 50050 -State Listen
Test-NetConnection 127.0.0.1 -Port 50050
```

`Test-NetConnection` の `TcpTestSucceeded : True` はMAINのloopback入口が開いていることを確認するだけで、WorkerのRPC接続まで保証するものではない。実際のRPC接続は次のE2E試験で確認する。

### 11.6 llama.cppの起動

```powershell
.\llama-cli.exe `
  -m .\model.gguf `
  -ngl 99 `
  --rpc 127.0.0.1:50050
```

llama.cpp側は通常の `--rpc host:port` と同じ指定を使う。llampipeがRPCプロトコルを解釈することはない。

## 12. 複数Workerの使い方

v0.1.0ではWorkerごとに `llampipe worker` とMAIN上の `llampipe server` を1プロセスずつ起動する。各ペアのP2PポートとMAINのローカル入口を重複させない。

| Worker | Worker IP | Worker P2P | MAIN P2P | MAIN local RPC |
|---|---|---:|---:|---:|
| PC1 | `10.34.47.55` | `51001` | `52001` | `50050` |
| PC2 | `10.34.47.56` | `51002` | `52002` | `50051` |
| PC3 | `10.34.47.57` | `51003` | `52003` | `50052` |

PC2の例:

```powershell
# PC2: ggml-rpc-server
.\ggml-rpc-server.exe -H 127.0.0.1 -p 50052

# PC2: llampipe worker
.\llampipe.exe worker `
  --bind 10.34.47.56:51002 `
  --peer 10.34.47.48:52002 `
  --target 127.0.0.1:50052
```

MAINで別プロセスとして:

```powershell
.\llampipe.exe server `
  --bind 10.34.47.48:52002 `
  --peer 10.34.47.56:51002 `
  --listen 127.0.0.1:50051
```

llama.cpp:

```powershell
.\llama-cli.exe -m .\model.gguf -ngl 99 `
  --rpc 127.0.0.1:50050,127.0.0.1:50051
```

各Worker PCでは `127.0.0.1:50052` を共通で使ってよい。別PCなのでローカルポートは競合しない。

## 13. ログ仕様

通常時は状態変化だけ表示し、接続失敗の高速リトライで画面を埋めない。

```text
[INFO] llampipe 0.1.0 (windows-x86_64)
[INFO] role=server bind=10.34.47.48:52001 peer=10.34.47.55:51001
[INFO] frontend listening at 127.0.0.1:50050
[INFO] connecting with TCP simultaneous open
[INFO] P2P connected
[INFO] peer handshake OK: worker / protocol=1
[READY] 127.0.0.1:50050 <-> 10.34.47.55:51001
[INFO] local client connected
[INFO] worker RPC target connected
[INFO] session closed; waiting for next local client
```

接続失敗は `--verbose` のときに個々の試行を表示し、通常ログでは数秒ごとに要約する。最低限、次のエラーを区別する。

- `invalid IPv4 endpoint`
- `local bind failed: address already in use`
- `local bind failed: address not available`
- `connect timeout`
- `peer unreachable or filtered`
- `handshake timeout`
- `handshake magic/version/role mismatch`
- `invalid frame` / `frame too large`
- `worker RPC target unavailable`
- `frontend listener failed`

## 14. テストとリリース判定

### 14.1 Unit test

- IPv4 endpointの正常・異常解析
- CLI必須引数、既定値、loopback制約
- HELLO encode/decode、magic/version/role/reserved不一致
- フレームheader、Big Endian length、最大長超過、未知type
- DATA分割転送、部分read/write
- 双方向FINとhalf-close
- OPEN_OK / OPEN_ERR

### 14.2 Integration test

- 2つのローカルプロセスでP2P接続を確立
- echo serverをRPC targetに見立てた双方向データ転送
- 大きなバイナリデータを欠落・順序変更なく転送
- 片方向EOF後も逆方向のデータを最後まで転送
- RPC target停止時にOPEN_ERRを返し、P2P自体は維持
- ローカルクライアント切断後、次のセッションを同じP2P接続で処理
- P2P切断後の再接続
- ポート競合時に誤ったsocket reuseをせず、明確に待機・再試行
- Ctrl+Cで正常終了

### 14.3 実機E2E（必須・最重要）

次の実環境をリリース判定環境として固定する。

- MAIN: `10.34.47.48`
- Worker: `10.34.47.55`
- Worker RPC: `127.0.0.1:50052`
- Worker P2P: `10.34.47.55:51001`
- MAIN P2P: `10.34.47.48:52001`
- MAIN local RPC: `127.0.0.1:50050`
- 受信Firewallルールを追加せず、管理者権限を使わない。

合格条件:

1. 両PCで通常ユーザーとして `llampipe.exe` を起動できる。
2. 両端がTCP Simultaneous Openで接続し、HELLO検証が成功する。
3. MAINに `127.0.0.1:50050` のLISTENができる。
4. `llama-cli --rpc 127.0.0.1:50050` がWorkerのGPUデバイスを認識する。
5. 実際にモデルロードと推論が最後まで完了する。
6. 推論セッションを終了し、次のセッションも同じP2P接続で処理できる。
7. WorkerまたはMAINの再起動・ネットワーク瞬断後に再接続できる。
8. 開発ツールのないWindows PCに `llampipe.exe` だけをコピーして起動できる。
9. 初回接続および再接続試験を複数回繰り返し、成功率と失敗理由を記録する。

**この実機E2Eを通過するまでは「動作確認済み」としない。** Unit testだけでTCP Hole Punchingの成功を主張しない。

## 15. トラブルシューティング

| 症状 | 主な確認点 |
|---|---|
| `local bind failed: address not available` | `--bind` がそのPCの現在のNIC IPv4と一致するか。`ipconfig` を確認 |
| `address already in use` | 同じP2Pポートで別のllampipeが動いていないか。前回接続のTIME_WAITが残っていないか |
| `connect timeout` が続く | 両側を起動しているか。`--bind` と `--peer` が相互に逆指定されているか。ネットワークが同時接続を許可するか |
| HELLO mismatch | 両端がllampipeであるか。異なるバージョンを混在させていないか。llampipe以外のプログラムとは接続できない |
| MAINの50050に接続できない | `llampipe server` が起動し、`--listen` が正しいか。他プロセスが50050を占有していないか |
| Worker RPC target unavailable | Workerで `ggml-rpc-server` が起動し、`127.0.0.1:50052` でLISTENしているか |
| トンネルREADYだがllama.cppが失敗 | `--rpc` のポート、WorkerのRPCログ、llama.cppのRPC対応ビルドを確認 |
| ネットワーク切断後に再接続できない | OSが固定P2Pポートを解放するまで待機。`SO_REUSEADDR`で強制bindしない |

WorkerのRPC待受確認:

```powershell
Get-NetTCPConnection -LocalPort 50052 -State Listen
Test-NetConnection 127.0.0.1 -Port 50052
```

MAINの入口確認:

```powershell
Get-NetTCPConnection -LocalPort 50050 -State Listen
Test-NetConnection 127.0.0.1 -Port 50050
```

## 16. 制約・セキュリティ

- llampipeは暗号化・認証を行わない。信頼できるLAN内だけで使用する。
- MAINの入口は `127.0.0.1` 限定。WorkerのRPC targetも `127.0.0.1` 限定。
- P2P peer endpointはコマンドで指定した相手だけを使う。
- llama.cppのRPC自体は公式に実験的・安全でない機能と注意されている。RPCをLANやインターネットへ直接公開しない。
- v0.1.0は通常の `--rpc host:port` 経由のWorkerアクセスを対象とする。RPCの追加listenポートやWorker間の別接続を必要とする高度な通信方式は対象外とし、必要性が確認された場合に別仕様で扱う。
- TCP Simultaneous Openがポリシーで遮断される環境では接続できない。llampipeはFirewallやネットワークポリシーを回避・変更しない。

## 17. 参考仕様

- TCP同時接続開始: [RFC 9293 §3.5](https://www.rfc-editor.org/rfc/rfc9293.html#section-3.5)
- Rust/Tokioでbind後にconnectできるsocket API: [Tokio `TcpSocket`](https://docs.rs/tokio/latest/tokio/net/struct.TcpSocket.html)
- Windowsでの `SO_REUSEADDR` の注意: [Microsoft Learn](https://learn.microsoft.com/en-us/windows/win32/winsock/using-so-reuseaddr-and-so-exclusiveaddruse)
- llama.cpp RPCの使い方・デフォルトlisten endpoint: [llama.cpp RPC README](https://github.com/ggml-org/llama.cpp/blob/master/tools/rpc/README.md)、[RPC server source](https://github.com/ggml-org/llama.cpp/blob/master/tools/rpc/rpc-server.cpp)

---

## v0.1.0 完了条件

次のすべてを満たした時点で `llampipe 0.1.0` 完了とする。

- [ ] `llampipe.exe --version` が `llampipe 0.1.0` を表示する。
- [ ] `server` / `worker` のCLIが本書どおり動く。
- [ ] ポータブルな単一EXEとして、追加ランタイムのインストールなしで起動する。
- [ ] 管理者権限なし、Firewall変更なしで動く。
- [ ] 指定した実機ペアでTCP Simultaneous Openが安定して成立する。
- [ ] HELLOとフレームの検証が行われる。
- [ ] MAIN loopbackからWorker loopback RPCまで双方向転送できる。
- [ ] FIN / 再接続 / エラー処理のテストが通る。
- [ ] 実機でGPU認識、モデルロード、推論完了を確認する。
- [ ] 他プロジェクト由来のコード・独自メッセージ定義・文章をコピーしていない。
