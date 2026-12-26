# llampipe (.NET)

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

## 特長

- **.NET 11 (C#) で実装**、単一 EXE (`llampipe.exe`)
- **UAC プロンプトなし** (`asInvoker` マニフェスト)
- **llama.cpp 自動ダウンロード**: Worker 起動時、`ggml-rpc-server` が無ければ最新の Windows x64 CPU ビルドを GitHub Releases から自動取得
- **短縮形 CLI**: `llampipe worker <MAIN_IP>` / `llampipe server <WORKER_IP>` だけで動作
- **複数 Worker 対応**: 1 つの server で最大複数台の Worker に接続
- **RPC server 監視**: `--rpc-server` で llampipe が `ggml-rpc-server` を起動・再起動・終了管理

## ビルド

```powershell
dotnet build --configuration Release
dotnet publish --configuration Release --self-contained false -r win-x64
```

生成物: `bin\Release\net11.0\win-x64\publish\llampipe.exe`

## 使い方

### クイックスタート

**Worker（GPU PC）**:

```powershell
.\llampipe.exe worker 10.34.47.48
```

これだけで完了です。llampipe が自動で:
1. `--target`（既定 `127.0.0.1:50052`）で既に `ggml-rpc-server` が動いていれば、それを使います
2. `llampipe.exe` と同じフォルダに `ggml-rpc-server.exe` があれば、それを起動します
3. どちらもなければ、llama.cpp の最新 Windows x64 CPU ビルドを GitHub Releases からダウンロード・展開して起動します

ダウンロードした llama.cpp は `%LOCALAPPDATA%\llampipe\llama.cpp\` にキャッシュされ、2回目以降は再利用されます。

**MAIN PC**:

```powershell
.\llampipe.exe server 10.34.47.55
```

起動順はどちらが先でも構いません。両端に `[READY]` が出たら準備完了です。

llama.cpp は MAIN で次のように使います:

```powershell
.\llama-cli.exe -m .\model.gguf -ngl 99 --rpc 127.0.0.1:50050
```

### Worker を複数使う

```powershell
# MAIN PC
.\llampipe.exe server 10.34.47.55 10.34.47.56

# 各 Worker PC
.\llampipe.exe worker 10.34.47.48
```

llama.cpp 用の `--rpc` の値は起動時に表示されます:

```text
[INFO] llama.cpp option for these workers: --rpc 127.0.0.1:50050,127.0.0.1:50051
```

### 0.1.0 の形（従来の指定）

```powershell
# Worker
.\ggml-rpc-server.exe -H 127.0.0.1 -p 50052
.\llampipe.exe worker --bind 10.34.47.55:51001 --peer 10.34.47.48:52001 --target 127.0.0.1:50052

# MAIN
.\llampipe.exe server --bind 10.34.47.48:52001 --peer 10.34.47.55:51001 --listen 127.0.0.1:50050
```

### `--rpc-server` の詳細

- `--rpc-server`（値なし）は `llampipe.exe` と同じフォルダーの `ggml-rpc-server.exe` を使います
- 別の場所なら `--rpc-server=C:\llama.cpp`（フォルダー）または `--rpc-server=C:\llama.cpp\ggml-rpc-server.exe` のように **`=` を付けて**指定します
- `ggml-rpc-server` に渡す追加オプションは `--` の後に書きます: `.\llampipe.exe worker 10.34.47.48 --rpc-server -- -d CUDA0 -c`
- RPC server の出力は `[RPC]` 付きで表示されます。終了した場合は自動再起動します
- llampipe が終了すると、RPC server も一緒に終了します（Windows Job Object）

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
| `WORKER_IP[:PORT]`（server） | Worker の IP。複数指定可。PORT は Worker の P2P ポート（既定 51001） |
| `MAIN_IP[:PORT]`（worker） | MAIN の IP。PORT は MAIN の P2P ポート（既定 52000 + 自分のIPの最後の数字） |
| `--bind IP[:PORT]` | 自分側のP2P送信元。省略時は自動推定 |
| `--peer IP:PORT` | 相手の `--bind`（0.1.0 の形） |
| `--listen IP:PORT` | server のみ。llama.cpp が接続するloopback入口 |
| `--target IP:PORT` | worker のみ。`ggml-rpc-server` の待受（loopbackのみ） |
| `--rpc-server[=PATH]` | worker のみ。`ggml-rpc-server` を起動・監視する |
| `-- RPC_ARGS...` | worker のみ。`--rpc-server` で起動する `ggml-rpc-server` への追加オプション |
| `--retry-ms N` | 再試行間隔（ミリ秒、既定 500） |
| `-v`, `--verbose` | 詳細なログ |

### 省略した値の決まり方

| 値 | 決まり方 |
|---|---|
| 自分のIP | 相手のIPへの経路で Windows が使うアドレス |
| Worker の P2P ポート | `51001` |
| MAIN の P2P ポート | `52000 + Worker の IP の最後の数字` |
| MAIN の llama.cpp 入口 | `127.0.0.1:50050`（Worker が複数なら `50051`、`50052`…） |
| Worker の RPC server | `127.0.0.1:50052` |

## ログ

```text
[INFO] role=server bind=10.34.47.48:52055 peer=10.34.47.55:51001 listen=127.0.0.1:50050
[INFO] local IP 10.34.47.48 auto-detected from the route to 10.34.47.55
[INFO] frontend listening at 127.0.0.1:50050
[INFO] P2P connected (10.34.47.48:52055 <-> 10.34.47.55:51001) after 3 attempt(s)
[INFO] peer handshake OK: worker / protocol=1
[READY] 127.0.0.1:50050 <-> 10.34.47.55:51001
[INFO] local client connected (127.0.0.1:61234)
[INFO] session closed (1954378 bytes sent, 8822 bytes received); waiting for next local client
```

## セキュリティ

llampipe は暗号化も認証も行いません。HELLO は誤接続防止用で、暗号学的な認証ではありません。信頼できる LAN 内だけで使用してください。

## ライセンス

Apache-2.0
