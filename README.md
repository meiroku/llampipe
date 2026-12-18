# llampipe

llama.cpp の `ggml-rpc-server` に、Inbound 接続が許可されていない環境から接続するための小さな TCP トンネルです。
MAIN PC と GPU Worker PC の両方が固定の送信元ポートから同時に `connect()` する **TCP Simultaneous Open** で直接接続します。
VPS・STUN・TURN・リレー・VPN・仮想NIC・管理者権限・Firewall 設定変更は使いません。

```text
MAIN PC                                      GPU Worker PC
llama-cli --rpc 127.0.0.1:50050              ggml-rpc-server (127.0.0.1:50052)
   |                                                ^
   v                                                |
127.0.0.1:50050                              llampipe worker
llampipe server  <===== direct TCP =====>  (bind 10.34.47.55:51001)
(bind 10.34.47.48:52001)   TCP simultaneous open
```

- 仕様書: [docs/llampipe-0.1.0.md](docs/llampipe-0.1.0.md)
- 実機E2E手順と記録テンプレート: [docs/E2E.md](docs/E2E.md)
- Linux 上での模擬E2E結果: [docs/test-report-linux-netns.md](docs/test-report-linux-netns.md)

## 状態

| 項目 | 状態 |
|---|---|
| 実装（CLI、Simultaneous Open、HELLO、フレーム、DATA/FIN転送、再接続） | 完了 |
| Unit / Integration test（Linux） | 合格 |
| 2つのnetwork namespaceとステートフルFirewallによる模擬E2E（実際の llama.cpp RPC を含む） | 合格 |
| Windows x64 単一EXE（MSVC、`+crt-static`、Windowsシステム DLL のみに依存） | ビルド確認済み |
| Windows 上の test / smoke test | 合格（GitHub Actions `windows-latest`: 全テスト、`dumpbin` による依存DLL検査、loopback 上の Simultaneous Open（片側を3秒遅れて起動）とデータ転送） |
| **指定実機ペア（10.34.47.48 ⇔ 10.34.47.55）でのE2E** | **未実施。[docs/E2E.md](docs/E2E.md) の手順で実施が必要** |

仕様 §14.3 のとおり、実機E2Eを通過するまでは「動作確認済み」とはしません。

## 入手・ビルド

配布物は `llampipe.exe` 1個です。インストール不要で、任意のフォルダーに置いて通常ユーザーで実行できます。

ビルド済みの EXE は [Releases](https://github.com/meiroku/llampipe/releases) から入手できます（`llampipe.exe` と、その SHA256 を記した `llampipe.exe.sha256`）。
ダウンロード後、PowerShell の `Get-FileHash .\llampipe.exe` の結果が `llampipe.exe.sha256` と一致することを確認してください。

リリースは `.github/workflows/release.yml` が作成します（Windows 上でテスト、`--version` とタグの一致確認、依存 DLL 検査、smoke test を実行してから公開）。始め方は次のどちらかです。

- GitHub の **Actions → Release → Run workflow** で、ブランチ `main` を選び、タグ名（例: `v0.1.0-rc.1`）を入力する。タグは実行したコミットに作られます。
- `v*` タグを push する（例: `git tag -a v0.1.0 -m "llampipe 0.1.0"` → `git push origin v0.1.0`）。

`v0.1.0-rc.1` のように `-` を含むタグはプレリリースになります。
各 push の CI でも、`llampipe-0.1.0-windows-x86_64` アーティファクトとして EXE が出力されます（保存期間は90日）。

Windows で自分でビルドする場合（Rust と Visual Studio Build Tools が必要）:

```powershell
rustup target add x86_64-pc-windows-msvc
cargo build --release --target x86_64-pc-windows-msvc
```

生成物は `target\x86_64-pc-windows-msvc\release\llampipe.exe` です。
`.cargo/config.toml` で `-C target-feature=+crt-static` を指定しているため、VC++ Redistributable は不要です。
（環境変数 `RUSTFLAGS` を設定すると設定ファイルの値は使われないので、その場合は `RUSTFLAGS` に `-C target-feature=+crt-static` を含めてください。）

依存 DLL の確認（Developer PowerShell for VS）:

```powershell
dumpbin /dependents target\x86_64-pc-windows-msvc\release\llampipe.exe
```

`KERNEL32.dll`、`ntdll.dll`、`ws2_32.dll`、`bcryptprimitives.dll`、`api-ms-win-core-synch-l1-2-0.dll` だけが表示され、`VCRUNTIME140.dll` や `api-ms-win-crt-*` が無ければOKです。

Linux から Windows 版をクロスビルドする場合は [cargo-xwin](https://github.com/rust-cross/cargo-xwin) を使えます:

```bash
cargo xwin build --release --target x86_64-pc-windows-msvc
```

## 使い方

両方のPCで同じ `llampipe.exe` を使います。

### 1. Worker（GPU PC、例: 10.34.47.55）

```powershell
.\ggml-rpc-server.exe -H 127.0.0.1 -p 50052
```

別の PowerShell で:

```powershell
.\llampipe.exe worker `
  --bind 10.34.47.55:51001 `
  --peer 10.34.47.48:52001 `
  --target 127.0.0.1:50052
```

### 2. Server（MAIN PC、例: 10.34.47.48）

```powershell
.\llampipe.exe server `
  --bind 10.34.47.48:52001 `
  --peer 10.34.47.55:51001 `
  --listen 127.0.0.1:50050
```

起動順はどちらが先でも構いません。どちらか片方だけでは接続は成立しないので、両方を起動したままにします。
両端に `[READY]` が出たら準備完了です。

### 3. llama.cpp（MAIN PC）

```powershell
.\llama-cli.exe -m .\model.gguf -ngl 99 --rpc 127.0.0.1:50050
```

`--rpc 127.0.0.1:50050 --list-devices` を付けると、Worker のデバイスが `RPC0: 127.0.0.1:50050 (... MiB, ... MiB free)` として表示されます。

複数Workerの場合は、Workerごとに `llampipe worker` と MAIN 上の `llampipe server` を1組ずつ起動し、P2Pポートと MAIN の `--listen` ポートを重複させないでください（仕様書 §12）。

## CLI

```text
llampipe --version
llampipe --help
llampipe server --bind IP:PORT --peer IP:PORT [--listen 127.0.0.1:50050] [--retry-ms 500] [-v]
llampipe worker --bind IP:PORT --peer IP:PORT [--target 127.0.0.1:50052] [--retry-ms 500] [-v]
```

| オプション | 意味 |
|---|---|
| `--bind IP:PORT` | 自分側のP2P送信元。そのPCのNICに実在するIPv4（`0.0.0.0` は不可）。起動時に存在を確認 |
| `--peer IP:PORT` | 相手の `--bind` |
| `--listen IP:PORT` | server のみ。llama.cpp が接続するloopback入口（loopback以外は拒否） |
| `--target IP:PORT` | worker のみ。`ggml-rpc-server` の待受（loopback以外は拒否） |
| `--retry-ms N` | 接続試行が失敗した後の再試行間隔（1〜3600000、既定 500） |
| `-v`, `--verbose` | 接続試行ごとのログと詳細な切断理由 |

IPv4 の数値表記だけを受け付けます。IPv6、ホスト名、DNS名、ポート0は接続試行の前にエラーになります。

終了コード: `0` = Ctrl+C による正常終了、`1` = 実行時の致命的エラー（例: `frontend listener failed`）、`2` = コマンドライン不正。

## ログ

通常は状態変化だけを表示します。接続試行の失敗は、最初の1回と失敗理由が変わったときに表示し、その後は10秒ごとに要約します（`-v` で全試行を表示）。
`[INFO]` / `[READY]` / `[DEBUG]` は標準出力、`[WARN]` / `[ERROR]` は標準エラーに出力します。ログファイルは作りません。

```text
[INFO] llampipe 0.1.0 (windows-x86_64)
[INFO] role=server bind=10.34.47.48:52001 peer=10.34.47.55:51001 listen=127.0.0.1:50050
[INFO] frontend listening at 127.0.0.1:50050
[INFO] connecting with TCP simultaneous open
[INFO] P2P connected (10.34.47.48:52001 <-> 10.34.47.55:51001) after 3 attempt(s), 1.2 s
[INFO] peer handshake OK: worker / protocol=1
[READY] 127.0.0.1:50050 <-> 10.34.47.55:51001
[INFO] local client connected (127.0.0.1:61234)
[INFO] worker RPC target connected
[INFO] session closed (1954378 bytes sent, 8822 bytes received); waiting for next local client
```

## トラブルシューティング

| 症状 | 確認点 |
|---|---|
| 起動時に `invalid value '...' for '--bind <IP:PORT>': ... is not assigned` | `--bind` のIPが `ipconfig` に表示される現在のIPv4と一致するか |
| `local bind failed: address already in use` | 同じP2Pポートで別の llampipe や他プログラムが動いていないか。llampipe は解放されるまで再試行を続ける（強制的な再利用はしない） |
| `local bind failed: access denied` / `frontend listener failed: ... access` | Hyper-V / WSL / Docker が予約したポート範囲の可能性。`netsh interface ipv4 show excludedportrange protocol=tcp` で確認し、範囲外のポートを使う |
| `connect timeout` が続く | 相手側も起動しているか。`--bind` と `--peer` が両端で逆になっているか。ネットワークが同時接続を通すか |
| `peer unreachable or filtered` | 相手PCに到達できない、または相手側でまだ llampipe が接続を試行していない |
| `handshake ... mismatch` | 相手が llampipe 0.1.0 か。server と worker を正しく起動しているか（llampipe 以外のプログラムとは接続できない） |
| `frontend listener failed` | 50050 を他プロセスが使用していないか |
| `worker RPC target unavailable` | Worker で `ggml-rpc-server` が `127.0.0.1:50052` で待ち受けているか |
| `[READY]` なのに llama.cpp が失敗する | `--rpc` のポート、Worker の RPC ログ、llama.cpp と ggml-rpc-server のバージョン一致（RPCプロトコルのバージョンが違うと接続できない） |

## 設計メモ

### プロトコル

- HELLO（12 byte）: `LLMPIPE1` + version `0x0001`（BE）+ role（server `0x01` / worker `0x02`）+ reserved `0x00`。両端が先に送信してから受信し、5秒以内に完了しなければ切断して再試行します。
- フレーム: 5 byte ヘッダー（type + BE u32 length）。`OPEN` `0x01`、`OPEN_OK` `0x02`、`OPEN_ERR` `0x03`（1 byte コード）、`DATA` `0x10`（1〜65536 byte）、`FIN` `0x11`。長さはpayloadを読む前に検証します。未知type、長さ不正、65536 byte超はプロトコルエラーとしてP2P接続を閉じます。
- `OPEN_ERR` コード: `0x01` RPC target が接続拒否、`0x02` 接続タイムアウト、`0x03` その他。
- 1つのP2P接続上でセッション（ローカルTCP接続1本）を順番に処理します。llama.cpp は1回の実行で多数の短いRPC接続を順に張りますが、すべて同じP2P接続を通ります。
- `FIN` は相手側ローカルTCPの write half だけを shutdown するので、half-close が保たれます。

### 仕様書に対する実装上の判断

仕様書で明示されていない点、または補足した点です。

1. **P2Pソケットは `connect()` の前から `SO_LINGER=0`（RSTで閉じる）。** 固定ポートを使うため、正常クローズで FIN_WAIT / TIME_WAIT が残ると、再接続時に同じポートへ bind できなくなります（Linuxで約60秒、Windowsでは最大数分）。トンネルを破棄するときだけでなく、ハンドシェイクの途中でタイムアウトして接続試行を打ち切るときもRSTで閉じるので、すぐに同じポートで再試行できます。また tokio の `OwnedWriteHalf` はdrop時にFINを送るため、P2Pストリームは `tokio::io::split` で分割しています。
2. **TCP keepalive（無通信10秒後、3秒間隔）。** プロトコルにPINGフレームが無いため、待機中に相手PCが再起動・断線しても気付けるよう OS の keepalive を使います。短い瞬断（数秒）では切断しません。
3. **Windows では P2P ソケットに `SO_EXCLUSIVEADDRUSE`。** `SO_REUSEADDR` は使いません（仕様どおり）。他プログラムが同じポートを横取りできないようにします。
4. **`socket2` を直接依存に追加。** 上記3つのソケットオプション設定のためです。`tokio` が既に依存しているcrateなので、依存crateの数は増えていません。
5. **ローカル側の I/O エラー**（llama.cpp や RPC server がリセットした場合）は、そのセッションだけを終了します（`FIN` を送り、相手の `FIN` まで残りのデータを破棄）。P2P接続は維持します。P2P側のエラー、プロトコルエラー、`OPEN` への応答タイムアウトはP2P接続を閉じて再接続します。
6. **Worker の RPC target 接続タイムアウトは 3000 ms。** server 側の `OPEN` タイムアウト（5000 ms）より短くし、`OPEN_ERR` が必ず先に届くようにしています。
7. **`--listen` / `--target` は IPv4 loopback（127.0.0.0/8）を許可。** `::1` は v0.1.0 では IPv4 のみのため受け付けません。
8. **`--bind` / `--peer` に loopback を指定可能。** 1台での動作確認（`scripts/windows-smoke.ps1`）のためです。
9. **`--bind` の存在確認**は、起動時にそのIPへ一時ポートでbindして行います（接続試行の前）。NIC一覧の取得APIは使いません。

## テスト

```bash
cargo test                      # unit + integration (Linux / Windows)
cargo clippy --all-targets
```

- `src/*` の unit test: endpoint 解析、CLI、HELLO、フレーム（部分read/write、最大長、未知type、cancel safety）、DATA/FIN 転送、half-close。
- `tests/tunnel.rs`: 実際の server/worker 制御フローを loopback TCP で実行（P2P接続は注入）。セッション再利用、16 MiB 転送、half-close、`OPEN_ERR`、P2P切断と再接続、同時接続の直列処理、HELLO不一致、プロトコルエラー。
- `tests/cli.rs`: 実行ファイルの `--version`、`--help`、入力検証、終了コード、`--bind` 不在、frontend ポート競合、Ctrl+C。
- `scripts/e2e_netns.py`（Linux、root）: 2つの network namespace（10.34.47.48 / 10.34.47.55）を veth で直結し、**両側に「自分から開始した接続以外のInbound TCPを破棄する」ステートフルFirewall**を設定した上で、実際の実行ファイル同士を Simultaneous Open で接続します。データ転送、実際の llama.cpp（`ggml-rpc-server` + `llama-completion`）、再起動、瞬断、長時間断と keepalive、ポート競合、Ctrl+C、繰り返し試行を検証します。

  ```bash
  cargo build --release
  sudo python3 scripts/e2e_netns.py --llama-bin /path/to/llama.cpp/build/bin --model stories260K.gguf
  ```

- `scripts/windows-smoke.ps1`: Windows 1台で echo server と worker/server を loopback 上で起動し、データ転送を確認します。

Linux の loopback（Firewallなし）では、まだ接続を試行していない側のOSが即座にRSTを返すため、両プロセスをほぼ同時に起動しない限り Simultaneous Open は成立しにくくなります。実環境の Windows では Firewall が SYN を破棄する（または Windows 自身が RST 受信後も SYN を再送する）ため、この問題は起きにくいはずです。Linux で試す場合は `scripts/e2e_netns.py` の構成を使ってください。

## セキュリティ

llampipe は暗号化も認証も行いません。HELLO は誤接続防止用で、暗号学的な認証ではありません。信頼できる LAN 内だけで使用してください。
MAIN の入口と Worker の RPC target は loopback に限定しています。llama.cpp の RPC 自体も安全でない実験的機能とされているので、RPC を LAN やインターネットへ直接公開しないでください。

## ライセンス

Apache-2.0。依存crateは MIT または Apache-2.0 です（コンパイル時のみ使う proc-macro 依存の `unicode-ident` は Unicode-3.0 のデータライセンスも含みます）。
他プロジェクトのコード、独自メッセージ形式、文章は使用していません。
