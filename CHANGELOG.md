# 変更履歴

## 0.2.0

0.1.0 のコマンドラインとプロトコル（HELLO version `0x0001`）はそのまま使えます。0.1.0 と 0.2.0 は混在させても接続できます。
詳細は [docs/llampipe-0.2.0.md](docs/llampipe-0.2.0.md)。

### 追加

- **短縮形のコマンドライン**: `llampipe worker <MAIN_IP>` / `llampipe server <WORKER_IP>`。
  - 自分のIPは相手への経路から自動で決めます。
  - ポートは両側で同じ規則から決まるので指定不要です（Worker `51001`、MAIN `52000 + Worker の IP の最後の数字`）。
  - `--bind` はIPだけでも指定できます。
- **1つの server で複数の Worker**: `llampipe server 10.34.47.55 10.34.47.56`。
  - Worker ごとに独立したトンネルを作り、llama.cpp の入口は `127.0.0.1:50050`、`50051`… です。
  - llama.cpp 用の `--rpc` の値と、全 Worker の接続状況を表示します。
- **`worker --rpc-server[=PATH] [-- RPC_ARGS]`**（任意）: llampipe が `ggml-rpc-server` を起動・監視します。
  - 出力を `[RPC]` 付きで表示し、終了したら再起動します。
  - DLL 不足などで起動できない場合は、理由と対処を表示して終了します。
  - llampipe の終了時（強制終了を含む）に一緒に終了させます。
  - `--target` で既に RPC server が動いていれば、それを使います。

### 修正

- 起動直後の Ctrl+C を取りこぼすことがある競合を修正しました（Ctrl+C ハンドラーを処理の開始前に登録）。

### テスト

- 結合テストを追加: 複数 Worker、RPC server の監視（テスト用の偽 RPC server を使用）。
- 実行ファイルのテストを追加: 短縮形、複数 Worker、`--rpc-server`。
- Linux 模擬E2E に3台目（Worker 2）を追加し、次を検証します。
  - 短縮形
  - Worker 2台での実際の llama.cpp
  - `--rpc-server` と実際の `ggml-rpc-server`
- CI で llama.cpp 公式リリースを使った検証を追加（Linux 模擬E2E と Windows）。

## 0.1.0

最初のリリース（[docs/llampipe-0.1.0.md](docs/llampipe-0.1.0.md)）。
