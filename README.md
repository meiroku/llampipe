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

- 仕様書: [docs/llampipe-0.1.0.md](docs/llampipe-0.1.0.md)、0.2.0 の追加分: [docs/llampipe-0.2.0.md](docs/llampipe-0.2.0.md)
- 変更履歴: [CHANGELOG.md](CHANGELOG.md)
- 実機E2E手順と記録テンプレート: [docs/E2E.md](docs/E2E.md)
- Linux 上での模擬E2E結果: [docs/test-report-linux-netns.md](docs/test-report-linux-netns.md)

## 状態

| 項目 | 状態 |
|---|---|
| 実装（CLI、Simultaneous Open、HELLO、フレーム、DATA/FIN転送、再接続） | 完了 |
| 0.2.0: 短縮形CLI、1つの server で複数 Worker、`worker --rpc-server` | 完了 |
| Unit / Integration test（Linux） | 合格 |
| network namespace とステートフルFirewallによる模擬E2E（実際の llama.cpp RPC、Worker 2台、`--rpc-server` を含む） | 合格 |
| Windows x64 単一EXE（MSVC、`+crt-static`、Windowsシステム DLL のみに依存） | ビルド確認済み |
| Windows 上の test / smoke test | 合格（GitHub Actions `windows-latest`: 全テスト、`dumpbin` による依存DLL検査、loopback 上の Simultaneous Open（片側を3秒遅れて起動）とデータ転送） |
| Windows 上の `--rpc-server` と llama.cpp 公式版（1台・loopback） | 合格（GitHub Actions: 公式 `ggml-rpc-server.exe` の起動・再起動・強制終了時の停止、`--list-devices`、推論、`llama-bench`。`ggml-rpc-server.exe` を DLL なしで単体コピーすると動かないこと（0xC0000135）とその案内も確認） |
| **指定実機ペア（10.34.47.48 ⇔ 10.34.47.55）でのE2E** | **未実施。[docs/E2E.md](docs/E2E.md) の手順で実施が必要** |

仕様 §14.3 のとおり、実機E2Eを通過するまでは「動作確認済み」とはしません。

## 入手・ビルド

配布物は `llampipe.exe` 1個です。インストール不要で、任意のフォルダーに置いて通常ユーザーで実行できます。

ビルド済みの EXE は [Releases](https://github.com/meiroku/llampipe/releases) から入手できます（`llampipe.exe` と、その SHA256 を記した `llampipe.exe.sha256`）。
ダウンロード後、PowerShell の `Get-FileHash .\llampipe.exe` の結果が `llampipe.exe.sha256` と一致することを確認してください。

リリースは `.github/workflows/release.yml` が作成します（Windows 上でテスト、`--version` とタグの一致確認、依存 DLL 検査、smoke test を実行してから公開）。始め方は次のどちらかです。

- GitHub の **Actions → Release → Run workflow** で、ブランチ `main` を選び、タグ名（例: `v0.2.0-rc.1`）を入力する。タグは実行したコミットに作られます。
- `v*` タグを push する（例: `git tag -a v0.2.0 -m "llampipe 0.2.0"` → `git push origin v0.2.0`）。

`v0.2.0-rc.1` のように `-` を含むタグはプレリリースになります。タグのバージョンは `llampipe --version` と一致している必要があります。
各 push の CI でも、`llampipe-windows-x86_64` アーティファクトとして EXE が出力されます（保存期間は90日）。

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

両方のPCで同じ `llampipe.exe` を使います。以下の例は MAIN `10.34.47.48`、Worker `10.34.47.55` です。

### かんたんな使い方（0.2.0）

**Worker（GPU PC）**: `llampipe.exe` を llama.cpp のフォルダー（`ggml-rpc-server.exe` と DLL があるフォルダー）にコピーして、

```powershell
.\llampipe.exe worker 10.34.47.48 --rpc-server
```

`--rpc-server` を付けると、llampipe が `ggml-rpc-server -H 127.0.0.1 -p 50052` を起動し、終了したら再起動し、llampipe の終了時に一緒に終了させます。
`ggml-rpc-server` を自分で起動する場合は、`--rpc-server` を付けずに `.\llampipe.exe worker 10.34.47.48` だけにします。

**MAIN PC**:

```powershell
.\llampipe.exe server 10.34.47.55
```

起動順はどちらが先でも構いません。どちらか片方だけでは接続は成立しないので、両方を起動したままにします。
両端に `[READY]` が出たら準備完了です。llama.cpp は MAIN で次のように使います。

```powershell
.\llama-cli.exe -m .\model.gguf -ngl 99 --rpc 127.0.0.1:50050
```

`--rpc 127.0.0.1:50050 --list-devices` を付けると、Worker のデバイスが `RPC0: 127.0.0.1:50050 (... MiB, ... MiB free)` として表示されます。

#### 省略した値の決まり方

| 値 | 決まり方 |
|---|---|
| 自分のIP | 相手のIPへの経路で Windows が使うアドレス（起動時に `local IP ... auto-detected` と表示。違う場合は `--bind 自分のIP` で指定） |
| Worker の P2P ポート | `51001` |
| MAIN の P2P ポート | `52000 + Worker の IP の最後の数字`（Worker `10.34.47.55` なら `52055`。Worker も同じ計算をするので指定不要） |
| MAIN の llama.cpp 入口 | `127.0.0.1:50050`（Worker が複数なら `50051`、`50052`…） |
| Worker の RPC server | `127.0.0.1:50052` |

ポートを指定したいときは `IP:PORT` で書けます。位置引数の PORT は**相手の** P2P ポートです（例: `worker 10.34.47.48:52001 --bind 10.34.47.55:51001`）。

### Worker を複数使う（0.2.0）

Worker PC ごとに `llampipe.exe worker <MAINのIP> --rpc-server` を起動し、MAIN では Worker の IP を並べて1つだけ起動します。

```powershell
.\llampipe.exe server 10.34.47.55 10.34.47.56
```

起動時に llama.cpp 用の指定が表示され、全 Worker がつながると `[READY] all 2 workers connected` が出ます。

```text
[INFO] llama.cpp option for these workers: --rpc 127.0.0.1:50050,127.0.0.1:50051
[READY] [10.34.47.55] 127.0.0.1:50050 <-> 10.34.47.55:51001
[READY] [10.34.47.56] 127.0.0.1:50051 <-> 10.34.47.56:51001
[READY] all 2 workers connected; run llama.cpp with --rpc 127.0.0.1:50050,127.0.0.1:50051
```

```powershell
.\llama-cli.exe -m .\model.gguf -ngl 99 --rpc 127.0.0.1:50050,127.0.0.1:50051
```

各 Worker のトンネルは独立していて、1台が切断・再起動しても他の Worker の接続には影響しません。
MAIN 側の P2P ポートは Worker の IP の最後の数字で決まるため、最後の数字が同じ Worker（例: `10.34.47.55` と `10.34.48.55`）は、MAIN 側の同じIPからは1つの server にまとめられません（エラーで案内されます）。その場合は一方を 0.1.0 の形で別の server として起動してください。

### 0.1.0 の形（引き続き使えます）

すべてを明示する従来の指定も、そのまま同じ動作で使えます。0.1.0 と 0.2.0 は混在させても接続できます（プロトコルは同じ）。

```powershell
# Worker
.\ggml-rpc-server.exe -H 127.0.0.1 -p 50052
.\llampipe.exe worker --bind 10.34.47.55:51001 --peer 10.34.47.48:52001 --target 127.0.0.1:50052
# MAIN
.\llampipe.exe server --bind 10.34.47.48:52001 --peer 10.34.47.55:51001 --listen 127.0.0.1:50050
```

片側だけ短縮形にする場合は、ポートが一致するよう注意してください（短縮形の MAIN 側ポートは上の表のとおり `52055` などになります）。

### `--rpc-server` の詳細

- `--rpc-server`（値なし）は `llampipe.exe` と同じフォルダーの `ggml-rpc-server.exe` を使います。別の場所なら `--rpc-server=C:\llama.cpp`（フォルダー）または `--rpc-server=C:\llama.cpp\ggml-rpc-server.exe` のように **`=` を付けて**指定します。
- `ggml-rpc-server` に渡す追加オプションは `--` の後に書きます: `.\llampipe.exe worker 10.34.47.48 --rpc-server -- -d CUDA0 -c`。`-H` と `-p` は `--target` から llampipe が指定します。
- **`ggml-rpc-server.exe` だけを別の場所にコピーしても動きません**（llama.cpp 公式の Windows 版で確認）。`ggml.dll`、`ggml-base.dll` を読み込み、実行時に `ggml-rpc.dll` と `ggml-cpu-*.dll`（CUDA 版は CUDA の DLL も）を読み込むので、同じリリースの DLL と同じフォルダーにある必要があります。また Microsoft Visual C++ 再頒布可能パッケージ（`VCRUNTIME140.dll`、`MSVCP140.dll`）も必要です。DLL が足りない場合、llampipe は `STATUS_DLL_NOT_FOUND` と対処を表示して終了します（再起動を繰り返しません）。
- RPC server の出力は `[RPC]` 付きで表示されます。終了した場合は 1 秒後に再起動し、失敗が続く間は間隔を最大 30 秒まで延ばします。
- `--target` で既に RPC server が動いていれば、それを使い、新たには起動しません。
- llampipe が強制終了された場合も、RPC server は一緒に終了します（Windows の Job Object）。

## CLI

```text
llampipe --version
llampipe --help
llampipe server [WORKER_IP[:PORT]]... [--bind IP[:PORT]] [--peer IP:PORT] [--listen 127.0.0.1:50050] [--retry-ms 500] [-v]
llampipe worker [MAIN_IP[:PORT]] [--bind IP[:PORT]] [--peer IP:PORT] [--target 127.0.0.1:50052]
                [--rpc-server[=PATH]] [--retry-ms 500] [-v] [-- RPC_ARGS...]
```

| 引数・オプション | 意味 |
|---|---|
| `WORKER_IP[:PORT]`（server） | Worker の IP。複数指定可（Worker ごとにトンネル）。PORT は Worker の P2P ポート（既定 51001） |
| `MAIN_IP[:PORT]`（worker） | MAIN の IP。PORT は MAIN の P2P ポート（既定 52000 + 自分のIPの最後の数字） |
| `--bind IP[:PORT]` | 自分側のP2P送信元。そのPCのNICに実在するIPv4（`0.0.0.0` は不可）。起動時に存在を確認。省略時は自動推定 |
| `--peer IP:PORT` | 相手の `--bind`（0.1.0 の形。位置引数とは併用不可） |
| `--listen IP:PORT` | server のみ。llama.cpp が接続するloopback入口（loopback以外は拒否）。Worker が複数なら連番 |
| `--target IP:PORT` | worker のみ。`ggml-rpc-server` の待受（loopback以外は拒否） |
| `--rpc-server[=PATH]` | worker のみ。`ggml-rpc-server` を起動・監視する。PATH はプログラムまたはそのフォルダー（省略時は llampipe と同じフォルダー） |
| `-- RPC_ARGS...` | worker のみ。`--rpc-server` で起動する `ggml-rpc-server` への追加オプション |
| `--retry-ms N` | 接続試行が失敗した後の再試行間隔（1〜3600000、既定 500） |
| `-v`, `--verbose` | 接続試行ごとのログと詳細な切断理由 |

IPv4 の数値表記だけを受け付けます。IPv6、ホスト名、DNS名、ポート0は接続試行の前にエラーになります。

終了コード: `0` = Ctrl+C による正常終了、`1` = 実行時の致命的エラー（例: `frontend listener failed`、`ggml-rpc-server` が DLL 不足で起動できない）、`2` = コマンドライン不正。

## ログ

通常は状態変化だけを表示します。接続試行の失敗は、最初の1回と失敗理由が変わったときに表示し、その後は10秒ごとに要約します（`-v` で全試行を表示）。
`[INFO]` / `[READY]` / `[DEBUG]` は標準出力、`[WARN]` / `[ERROR]` は標準エラーに出力します。ログファイルは作りません。

```text
[INFO] llampipe 0.2.0 (windows-x86_64)
[INFO] role=server bind=10.34.47.48:52055 peer=10.34.47.55:51001 listen=127.0.0.1:50050
[INFO] local IP 10.34.47.48 auto-detected from the route to 10.34.47.55 (override with --bind)
[INFO] P2P port 52055 = 52000 + last octet of worker 10.34.47.55 (the worker derives the same)
[INFO] frontend listening at 127.0.0.1:50050
[INFO] connecting with TCP simultaneous open
[INFO] P2P connected (10.34.47.48:52055 <-> 10.34.47.55:51001) after 3 attempt(s), 1.2 s
[INFO] peer handshake OK: worker / protocol=1
[READY] 127.0.0.1:50050 <-> 10.34.47.55:51001
[INFO] local client connected (127.0.0.1:61234)
[INFO] worker RPC target connected
[INFO] session closed (1954378 bytes sent, 8822 bytes received); waiting for next local client
```

Worker で `--rpc-server` を使うと、RPC server の出力が `[RPC]` 付きで混ざります。

```text
[INFO] starting ggml-rpc-server: C:\llama.cpp\ggml-rpc-server.exe -H 127.0.0.1 -p 50052
[READY] 10.34.47.48:52055 <-> 127.0.0.1:50052 (waiting for OPEN)
[RPC] Starting RPC server ...
[RPC]   endpoint       : 127.0.0.1:50052
```

## トラブルシューティング

| 症状 | 確認点 |
|---|---|
| 起動時に `invalid value '...' for '--bind <IP[:PORT]>': ... is not assigned` | `--bind` のIPが `ipconfig` に表示される現在のIPv4と一致するか |
| `local IP ... auto-detected` のIPが違う（VPN や別のNICのIP） | `--bind 正しいIP` で指定する。相手側には、こちらの実際のIPを指定する |
| 片側だけ 0.1.0 の形にしたら接続しない | 両側のポートが一致しているか。短縮形の MAIN 側ポートは `52000 + Worker IP の最後の数字`（例 `52055`）で、0.1.0 の例の `52001` ではない |
| `local bind failed: address already in use` | 同じP2Pポートで別の llampipe や他プログラムが動いていないか。llampipe は解放されるまで再試行を続ける（強制的な再利用はしない） |
| `local bind failed: access denied` / `frontend listener failed: ... access` | Hyper-V / WSL / Docker が予約したポート範囲の可能性。`netsh interface ipv4 show excludedportrange protocol=tcp` で確認し、範囲外のポートを使う |
| `connect timeout` が続く | 相手側も起動しているか。`--bind` と `--peer` が両端で逆になっているか。ネットワークが同時接続を通すか |
| 両端を停止直後に再起動したら `connect timeout` が続く | 途中の Firewall が前回の接続の状態を覚えている可能性があります。両端を止めて2分ほど待ってから起動し直してください（模擬環境で一度だけ観測、原因は未確定） |
| `peer unreachable or filtered` | 相手PCに到達できない、または相手側でまだ llampipe が接続を試行していない |
| `handshake ... mismatch` | 相手が llampipe（0.1.0 / 0.2.0）か。server と worker を正しく起動しているか（llampipe 以外のプログラムとは接続できない） |
| `frontend listener failed` | 50050 を他プロセスが使用していないか |
| `worker RPC target unavailable` | Worker で `ggml-rpc-server` が `127.0.0.1:50052` で待ち受けているか（`--rpc-server` を使うと llampipe が起動する） |
| `ggml-rpc-server exited (exit code 0xC0000135)` | DLL 不足。`ggml-rpc-server.exe` を同じリリースの DLL と同じフォルダーに置き、`llampipe.exe` もそこへコピーする |
| `ggml-rpc-server exited (exit code 0xC0000139)` / `0xC000007B` | 別のリリースの DLL が混ざっている、または破損。llama.cpp の zip を展開し直す |
| `ggml-rpc-server exited ...; see the [RPC] lines above` | すぐ上の `[RPC]` 行のエラー（ポート使用中、オプションの誤りなど） |
| `ggml-rpc-server.exe was not found next to llampipe.exe` | `llampipe.exe` を llama.cpp のフォルダーにコピーするか、`--rpc-server=フォルダー` を指定する |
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
7. **`--listen` / `--target` は IPv4 loopback（127.0.0.0/8）を許可。** `::1` は IPv4 のみのため受け付けません。
8. **`--bind` / `--peer` に loopback を指定可能。** 1台での動作確認（`scripts/windows-smoke.ps1`）のためです。
9. **`--bind` の存在確認**は、起動時にそのIPへ一時ポートでbindして行います（接続試行の前）。NIC一覧の取得APIは使いません。

0.2.0 で追加した点（詳細は [docs/llampipe-0.2.0.md](docs/llampipe-0.2.0.md)）:

10. **自分のIPの推定**は、UDP ソケットを相手に `connect()` して OS が選んだ送信元アドレスを読むだけです（パケットは送信しません）。
11. **MAIN 側のP2Pポートは Worker の IP だけから決めます**（`52000 + 最後の数字`）。Worker 側も自分のIPから同じ値を計算できるので、両端で設定をやり取りする必要がありません。
12. **複数 Worker は1スレッド上の独立したトンネル**です。各トンネルは 0.1.0 の server と同じコードで動き、ログ行に Worker の IP を付けます（tokio の task-local）。Worker が1台のときはタグを付けないので、ログは 0.1.0 と同じ形です。
13. **`--rpc-server` は opt-in** です。指定しなければ 0.1.0 と同じく RPC server を起動しません。起動した RPC server は Windows では `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` の Job Object（kernel32 を直接呼び出し、crate は追加していません）、Linux では `PR_SET_PDEATHSIG` で llampipe と一緒に終了させます。
14. **Ctrl+C ハンドラーは処理の開始前に登録**します（0.1.0 では起動直後の Ctrl+C を取りこぼす可能性がありました）。

## テスト

```bash
cargo test                      # unit + integration (Linux / Windows)
cargo clippy --all-targets
```

- `src/*` の unit test: endpoint 解析、CLI、短縮形の値の決め方（両側が同じペアになること）、HELLO、フレーム（部分read/write、最大長、未知type、cancel safety）、DATA/FIN 転送、half-close、RPC server のパス解決と終了コードの解釈。
- `tests/tunnel.rs`: 実際の server/worker 制御フローを loopback TCP で実行（P2P接続は注入）。セッション再利用、16 MiB 転送、half-close、`OPEN_ERR`、P2P切断と再接続、同時接続の直列処理、HELLO不一致、プロトコルエラー、1つの server で3台の Worker。
- `tests/rpcserver.rs`: `--rpc-server` の起動・再起動・既存の RPC server の利用・致命的な終了コード・停止（`examples/fake_rpc_server.rs` を RPC server の代わりに使用）。
- `tests/cli.rs`: 実行ファイルの `--version`、`--help`、入力検証、終了コード、`--bind` 不在、frontend ポート競合、Ctrl+C、短縮形、複数 Worker、`--rpc-server`、llampipe を SIGKILL したときの RPC server の終了（Linux）。
- `scripts/e2e_netns.py`（Linux、root）: network namespace（MAIN 10.34.47.48 / Worker 10.34.47.55 / Worker 2 10.34.47.56）をブリッジでつなぎ、**各 namespace に「自分から開始した接続以外のInbound TCPを破棄する」ステートフルFirewall**を設定した上で、実際の実行ファイル同士を Simultaneous Open で接続します。データ転送、実際の llama.cpp（`ggml-rpc-server` + `llama-completion`）、再起動、瞬断、長時間断と keepalive、ポート競合、Ctrl+C、繰り返し試行（ここまでは 0.1.0 の形のCLI）に加え、短縮形、Worker 2台での llama.cpp、`--rpc-server`（強制終了からの再起動、Ctrl+C）を検証します。CI では llama.cpp 公式の Ubuntu 版を使います。

  ```bash
  cargo build --release
  sudo python3 scripts/e2e_netns.py --llama-bin /path/to/llama.cpp/build/bin --model stories260K.gguf
  ```

- `scripts/windows-smoke.ps1`: Windows 1台で echo server と worker/server を loopback 上で起動し、データ転送を確認します。
- `scripts/windows-llama.ps1`: Windows 1台で llama.cpp 公式の Windows 版を使い、`ggml-rpc-server.exe` を DLL なしで単体コピーした場合の挙動、llama.cpp フォルダー内での `worker --rpc-server` + `server` + 推論、RPC server の再起動、llampipe 強制終了時の RPC server の終了を確認します（CI で実行）。

Linux の loopback（Firewallなし）では、まだ接続を試行していない側のOSが即座にRSTを返すため、両プロセスをほぼ同時に起動しない限り Simultaneous Open は成立しにくくなります。実環境の Windows では Firewall が SYN を破棄する（または Windows 自身が RST 受信後も SYN を再送する）ため、この問題は起きにくいはずです。Linux で試す場合は `scripts/e2e_netns.py` の構成を使ってください。

## セキュリティ

llampipe は暗号化も認証も行いません。HELLO は誤接続防止用で、暗号学的な認証ではありません。信頼できる LAN 内だけで使用してください。
MAIN の入口と Worker の RPC target は loopback に限定しています。llama.cpp の RPC 自体も安全でない実験的機能とされているので、RPC を LAN やインターネットへ直接公開しないでください。

## ライセンス

Apache-2.0。依存crateは MIT または Apache-2.0 です（コンパイル時のみ使う proc-macro 依存の `unicode-ident` は Unicode-3.0 のデータライセンスも含みます）。
他プロジェクトのコード、独自メッセージ形式、文章は使用していません。
