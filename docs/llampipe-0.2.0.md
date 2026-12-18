# llampipe 0.2.0 仕様（0.1.0 からの差分）

0.1.0 の仕様（[llampipe-0.1.0.md](llampipe-0.1.0.md)）に対する追加・変更点だけを記します。
書かれていない事項（HELLO、フレーム、タイムアウト、再接続、制約事項など）はすべて 0.1.0 のままです。

## 1. 目的

0.1.0 は動作するが、使うときの手間が大きい。

- 両PCで IP とポートを `--bind` / `--peer` で正確に（互いに逆向きで）指定する必要がある
- Worker を増やすたびに MAIN で `llampipe server` を1つずつ起動し、ポートを重複しないよう管理する必要がある
- Worker PC では `ggml-rpc-server` と `llampipe worker` の2つを起動し、両方を見張る必要がある

0.2.0 はこれらを減らす。**既存の使い方と互換性を壊さないこと**を最優先とする。

## 2. 互換性

- 0.1.0 のオプション（`--bind IP:PORT --peer IP:PORT --listen --target --retry-ms -v`）はすべてそのまま使え、同じ接続先・同じ動作になる。
- プロトコルは変更しない（HELLO の version は `0x0001` のまま）。**0.1.0 と 0.2.0 を混在させても接続できる。**
- Worker が1台の場合、server のログの各行の形式は 0.1.0 と同じ（起動時の `[INFO]` 行が増えるだけ）。
- 終了コードの意味は同じ（0 = Ctrl+C、1 = 実行時の致命的エラー、2 = コマンドライン不正）。
- 依存crateは増やさない（tokio の `process` feature を有効化するだけ）。Windows の Job Object は kernel32 の関数を直接宣言して呼ぶ。

## 3. 短縮形のコマンドライン

```text
llampipe worker <MAIN_IP[:PORT]> [--bind IP[:PORT]] [--target 127.0.0.1:50052] [--rpc-server[=PATH]] [-- RPC_ARGS...]
llampipe server <WORKER_IP[:PORT]>... [--bind IP] [--listen 127.0.0.1:50050]
```

例（MAIN `10.34.47.48`、Worker `10.34.47.55`）:

```powershell
# Worker PC
.\llampipe.exe worker 10.34.47.48
# MAIN PC
.\llampipe.exe server 10.34.47.55
```

### 3.1 省略した値の決め方

| 値 | 決め方 |
|---|---|
| 自分のIP（`--bind` のIP） | 相手のIPへの経路で OS が使う送信元アドレス。UDP ソケットを相手に `connect()` して `local_addr()` を読む（パケットは送信しない）。決めたIPは起動時にログに出す |
| Worker の P2P ポート | `51001` |
| MAIN の P2P ポート | `52000 + Worker の IP の第4オクテット`（例: Worker `10.34.47.55` → `52055`） |
| server の `--listen` | `127.0.0.1:50050`。Worker が複数なら指定順に `50050`、`50051`、`50052`… |

MAIN のポートは **Worker のIPだけから計算する**ので、Worker（自分のIPを知っている）と MAIN（Worker のIPを指定される）が、設定のやり取りなしに同じ値になる。

- `WORKER_IP:PORT` の PORT は Worker の P2P ポート、`MAIN_IP:PORT` の PORT は MAIN の P2P ポート（0.1.0 の `--peer` と同じ意味）。
- `--bind IP` はIPだけ指定（ポートは上の表で決める）。`--bind IP:PORT` は 0.1.0 と同じ。
- `--peer IP:PORT` は `IP:PORT` を位置引数で指定するのと同じ。位置引数と `--peer` の両方を指定するとエラー。
- 0.1.0 の形（`--bind IP:PORT --peer IP:PORT`）を指定したときは、何も推定しない。

### 3.2 エラー（終了コード 2、接続試行の前）

- 相手のアドレスが無い（`llampipe server` だけ等）
- 位置引数と `--peer` の併用
- 自分のIPを決められない（相手への経路が無い）。`--bind` で指定するよう案内する
- 同じ Worker を2回指定した
- 2台の Worker が同じローカル P2P エンドポイントになる（同じ自IPで、第4オクテットが同じ Worker）。どちらかを 0.1.0 の形で別プロセスにするよう案内する
- Worker が複数なのに `--bind IP:PORT`（ポート付き）を指定した
- `--listen` のポートに連番の空きが無い（65535 を超える）
- `--bind` と `--peer` が同じエンドポイントになる

## 4. 1つの server で複数の Worker

```powershell
.\llampipe.exe server 10.34.47.55 10.34.47.56
```

- Worker ごとに独立したトンネル（loopback 入口 + P2P 接続）を作る。各トンネルの動作（接続、HELLO、セッション、再接続）は 0.1.0 の server と同じ。1台の切断・再接続は他のトンネルに影響しない。
- 全トンネルは1つのスレッド上で並行に動く。
- 入口は `--listen` から連番。起動時に llama.cpp 用の値を表示する:
  `[INFO] llama.cpp option for these workers: --rpc 127.0.0.1:50050,127.0.0.1:50051`
- Worker が複数のときは、各トンネルのログ行に Worker の IP を付ける:
  `[READY] [10.34.47.55] 127.0.0.1:50050 <-> 10.34.47.55:51001`
- 全 Worker が接続されると `[READY] all 2 workers connected; run llama.cpp with --rpc ...` を表示する。どれかが切断すると `[WARN] 1 of 2 workers connected; ...` を表示する。
- 起動時に全ての入口を開く。どれか1つでも開けなければ致命的エラー（終了コード 1）。

Worker 側は 0.2.0 でも1台につき1プロセス（`llampipe worker MAIN_IP`）。1台の Worker PC に GPU が複数ある場合は、1つの `ggml-rpc-server` が複数デバイスを公開する（`-d` オプション）。

## 5. `worker --rpc-server`（任意）

```powershell
.\llampipe.exe worker 10.34.47.48 --rpc-server
.\llampipe.exe worker 10.34.47.48 --rpc-server=C:\llama.cpp -- -d CUDA0 -c
```

指定したときだけ、llampipe が `ggml-rpc-server` を起動・監視する。指定しなければ 0.1.0 と同じく、利用者が起動した RPC server に接続する。

### 5.1 実行するプログラム

- `--rpc-server`（値なし）: `llampipe.exe` と同じフォルダーの `ggml-rpc-server.exe`（無ければ旧名 `rpc-server.exe`）。
- `--rpc-server=PATH`: PATH がフォルダーならその中の `ggml-rpc-server.exe`、ファイルならそのファイル（Windows では `.exe` を省略可）。値は必ず `=` で付ける（`--rpc-server 10.34.47.48` は「値なしの `--rpc-server`」と「MAIN_IP」と解釈される）。
- 見つからなければ終了コード 2。

**`ggml-rpc-server.exe` は単体では動かない**（llama.cpp 公式の Windows CPU 版 `b13435` で確認）。`ggml.dll` と `ggml-base.dll` をインポートし、実行時に同じフォルダーの `ggml-rpc.dll` と CPU バックエンド `ggml-cpu-*.dll`（CUDA 版は CUDA の DLL も）を読み込む。さらに Microsoft Visual C++ ランタイム（`VCRUNTIME140.dll`、`MSVCP140.dll`）も必要。そのため、`llampipe.exe` を llama.cpp のフォルダーにコピーして `--rpc-server` を付けるのが標準的な使い方になる。

### 5.2 起動

- コマンドライン: `ggml-rpc-server -H <--target のIP> -p <--target のポート> [RPC_ARGS...]`。`--target` は loopback 限定なので、RPC server がネットワークに公開されることはない。RPC_ARGS に `-H`/`--host`/`-p`/`--port` を含めるとエラー（終了コード 2）。
- 作業フォルダーはプログラムのフォルダー。標準入力は閉じ、標準出力と標準エラーは `[RPC] ` を付けて llampipe の標準出力に表示する。
- 起動前に `--target` へ接続を試み、既に何かが接続を受け付けていれば、その RPC server を使い、新たには起動しない（ログに表示）。

### 5.3 監視と再起動

- RPC server が終了したら、終了コードとともにログに表示し、1秒後に再起動する。続けて失敗する間は待ち時間を2倍ずつ延ばす（最大30秒）。60秒以上動いた後の終了では1秒に戻す。
- 再起動の前に `--target` を確認し、別のプログラムが受け付けていれば再起動しない。
- 次の終了コードは「この PC ではそのまま動かない」ことを示すので、再起動せずに説明を表示して llampipe を終了する（終了コード 1）:

  | コード | 意味 | 表示する対処 |
  |---|---|---|
  | `0xC0000135` | DLL が見つからない | 同じリリースの DLL と同じフォルダーに置く（llampipe.exe をそのフォルダーへ）。VC++ ランタイムも必要 |
  | `0xC0000139` | DLL のエントリポイントが無い | exe と DLL のリリースが混在している |
  | `0xC000007B` | イメージ形式が不正 | DLL の破損・アーキテクチャ違い。展開し直す |
  | `0xC000001D` | 不正な命令 | この CPU で使えない命令を使うビルド。別のビルドを使う |
  | `127`（Linux） | 共有ライブラリが見つからない | `libggml*.so` と同じ場所に置く |

- `0xFFFFFFFF`（Windows）は他のプログラムによる強制終了（`taskkill /F`、`Stop-Process` など）として表示し、再起動する。
- Ctrl+C はコンソール上の全プロセスに届くので、RPC server の Ctrl+C による終了（`0xC000013A` / SIGINT）は情報として表示するだけにする。
- RPC server が（再）起動中に `OPEN` が来た場合、worker は接続拒否の間 RPC target への接続を最大 3000 ms 再試行してから `OPEN_ERR` を返す（`--rpc-server` を指定したときだけ。server 側の `OPEN` タイムアウト 5000 ms より短い）。

### 5.4 終了

- llampipe の終了時（Ctrl+C、致命的エラー）には RPC server も終了させる。
- llampipe が強制終了された場合（タスクマネージャー等）も RPC server が残らないようにする。Windows では RPC server を `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` の Job Object に入れ、Linux では `PR_SET_PDEATHSIG`（SIGKILL）を設定する。

## 6. その他の変更

- Ctrl+C のハンドラーを処理の開始前に登録する（0.1.0 では起動直後の Ctrl+C を取りこぼす競合があった）。
- `--bind` の値の表示名を `IP[:PORT]` とした（起動時の「NIC に存在しない」エラーの文言を含む）。

## 7. テスト

- 単体テスト: 短縮形の解析、値の決め方（両側で同じペアになること）、エラー条件、RPC server のパス解決、終了コードの解釈。
- 結合テスト: 1つの server で3台の Worker（同時転送、1台の切断と再接続が他に影響しないこと）、RPC server の起動・再起動・既存の RPC server の利用・致命的な終了コード・llampipe 終了時の停止（`examples/fake_rpc_server.rs` を使う）。
- 実行ファイルのテスト: 短縮形、自IPの推定、複数 Worker、`--rpc-server`、SIGKILL された llampipe と一緒に RPC server が終了すること（Linux）。
- Linux 模擬E2E（`scripts/e2e_netns.py`）: 3つ目の namespace（Worker 2: `10.34.47.56`）を追加し、短縮形、複数 Worker と実際の llama.cpp、`--rpc-server` と実際の `ggml-rpc-server`（強制終了からの再起動、Ctrl+C）を検証する。
- Windows（GitHub Actions）: llama.cpp 公式の Windows CPU 版を取得し、`ggml-rpc-server.exe` を DLL なしで単体コピーした場合の挙動と、llama.cpp フォルダー内での `--rpc-server` + 推論、RPC server の再起動、llampipe 強制終了時の RPC server 終了を検証する（`scripts/windows-llama.ps1`）。

## 8. リリース条件

0.1.0 と同じく、指定実機ペアでの E2E（[E2E.md](E2E.md)）を通過するまで「動作確認済み」とはしない。
0.2.0 では、0.1.0 の形に加えて短縮形と `--rpc-server` も実機で確認する（E2E.md の 0.2.0 の節）。
