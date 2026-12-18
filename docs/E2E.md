# llampipe 実機E2E手順（リリース判定）

仕様書 §14.3 の実機E2Eを実施・記録するための手順です。
**この試験を通過するまで、llampipe を「動作確認済み」としません。**

手順 0〜7 は 0.1.0 の形のコマンドライン（すべて明示）で行います（0.2.0 でも同じ動作です）。
0.2.0 では続けて [8. 0.2.0 の追加確認](#8-020-の追加確認) も行います。

| 役割 | IPv4 | P2P | ローカル |
|---|---|---:|---|
| MAIN | `10.34.47.48` | `52001` | `127.0.0.1:50050`（llama.cpp の入口） |
| Worker | `10.34.47.55` | `51001` | `127.0.0.1:50052`（ggml-rpc-server） |

前提:

- 両PCとも **通常ユーザー** で実行する（「管理者として実行」は使わない）。
- 受信 Firewall ルールを追加しない。Firewall、レジストリ、ルーティング、NIC 設定を変更しない。
- llama.cpp の `llama-cli` と `ggml-rpc-server` は **同じバージョン**（RPC 対応ビルド）を使う。
- `llampipe.exe` は [Releases](https://github.com/meiroku/llampipe/releases)、GitHub Actions のアーティファクト `llampipe-windows-x86_64`、または README のビルド手順で作った EXE を使う。

記録用に、各PCで PowerShell を開いたら次を実行してログを残すと便利です（任意）:

```powershell
Start-Transcript -Path "$HOME\llampipe-e2e-$(Get-Date -Format yyyyMMdd-HHmmss).txt"
```

---

## 0. 事前確認

各PCで:

```powershell
.\llampipe.exe --version          # → llampipe 0.2.0
ipconfig                          # MAIN: 10.34.47.48 / Worker: 10.34.47.55 が有効なアダプターにあること
whoami /groups | findstr /i "S-1-16-12288"   # 何も表示されない = 管理者権限で実行していない
netsh interface ipv4 show excludedportrange protocol=tcp   # 50050-50052, 51001, 52001, 52055 が予約範囲に入っていないこと
```

Firewall ルール数を記録しておき、試験後に変化していないことを確認します:

```powershell
(Get-NetFirewallRule | Measure-Object).Count
```

## 1. 起動（合格条件 1〜3）

**Worker（10.34.47.55）** — PowerShell 1:

```powershell
.\ggml-rpc-server.exe -H 127.0.0.1 -p 50052
```

PowerShell 2:

```powershell
Test-NetConnection 127.0.0.1 -Port 50052      # TcpTestSucceeded : True
.\llampipe.exe worker --bind 10.34.47.55:51001 --peer 10.34.47.48:52001 --target 127.0.0.1:50052
```

**MAIN（10.34.47.48）**:

```powershell
.\llampipe.exe server --bind 10.34.47.48:52001 --peer 10.34.47.55:51001 --listen 127.0.0.1:50050
```

確認:

- [ ] 両PCで通常ユーザーのまま起動できた（UAC や Firewall のダイアログが出ない）
- [ ] 両端に `P2P connected` → `peer handshake OK` → `[READY]` が出た
- [ ] MAIN で `Get-NetTCPConnection -LocalPort 50050 -State Listen` に `127.0.0.1` の LISTEN がある
- [ ] 両PCで `Get-NetTCPConnection -LocalPort 52001`（MAIN）/ `51001`（Worker）が `Established` で、相手の IP:ポートが正しい

## 2. GPU 認識・モデルロード・推論（合格条件 4〜5）

MAIN で:

```powershell
.\llama-cli.exe --rpc 127.0.0.1:50050 --list-devices
```

- [ ] `RPC0: 127.0.0.1:50050 (xxxxx MiB, xxxxx MiB free)` のように Worker の GPU メモリ容量が表示される

```powershell
.\llama-cli.exe -m .\model.gguf -ngl 99 --rpc 127.0.0.1:50050 -p "こんにちは" -n 128
```

- [ ] モデルロードが最後まで完了し、レイヤーが RPC デバイスに割り当てられる（`-v` を付けると `using device RPC0 (127.0.0.1:50050)` や `assigned to device RPC0` が表示される）
- [ ] 推論が最後まで完了し、文章が生成される
- [ ] Worker 側で GPU が使われている（タスクマネージャーの GPU 使用率 / `nvidia-smi` 等）
- [ ] llampipe の両端で `session closed (...)` が出て、エラーが無い

## 3. 同じP2P接続での次のセッション（合格条件 6）

llama-cli を終了し、もう一度同じコマンドを実行します。

- [ ] 2回目も推論が完了する
- [ ] MAIN 側ログで `P2P connected` が増えていない（同じP2P接続が再利用された）

## 4. 再起動・瞬断からの再接続（合格条件 7）

それぞれ実施後、手順2の推論が再び成功することを確認します。

| # | 操作 | 期待 |
|---|---|---|
| 4-1 | Worker の llampipe を Ctrl+C で停止し、再度起動 | MAIN に `P2P connection lost` → 再接続 → 両端 `[READY]` |
| 4-2 | MAIN の llampipe を Ctrl+C で停止し、再度起動 | 同上 |
| 4-3 | Worker の llampipe のウィンドウを閉じる（強制終了）→ 再度起動 | 同上 |
| 4-4 | 待機中に Worker の LAN ケーブルを抜く / Wi-Fi を切る（5秒）→ 戻す | 切断されずにそのまま使える（数秒の瞬断では切れない） |
| 4-5 | 待機中に Worker のネットワークを 60秒以上切断 → 戻す | 約40秒以内に `P2P connection lost`（keepalive）、復旧後に自動で再接続 |
| 4-6 | Worker PC を再起動し、ggml-rpc-server と llampipe worker を起動し直す | MAIN は自動で再接続する |
| 4-7 | ggml-rpc-server だけを停止して llama-cli を実行 → 起動し直して再実行 | 1回目は MAIN に `worker RPC target unavailable`、P2P は切れない。2回目は成功 |

## 5. ポータブル性（合格条件 8）

Rust・Visual Studio・VC++ Redistributable が入っていない Windows PC（または新規ユーザー環境）に `llampipe.exe` だけをコピーして:

```powershell
.\llampipe.exe --version
.\llampipe.exe server --help
```

- [ ] DLL 不足のエラーなしで起動する
- [ ] 実行後もレジストリ・サービス・タスクスケジューラ・PATH・環境変数・Firewall ルール数が変わっていない（ファイルも作成されない）

## 6. 繰り返し試験（合格条件 9）

初回接続と再接続を複数回（目安 10回以上）繰り返し、結果を記録します。
「READYまで」は、2台目を起動してから両端に `[READY]` が出るまでの秒数です（ログの `after N attempt(s), X s` も参照）。

| # | 日時 | 種類（初回 / Worker再起動 / MAIN再起動 / 瞬断） | 先に起動した側 | READYまで（秒） | 試行回数 | 成否 | 失敗時のログ（最後のエラー） |
|---:|---|---|---|---:|---:|---|---|
| 1 | | | | | | | |
| 2 | | | | | | | |
| 3 | | | | | | | |
| 4 | | | | | | | |
| 5 | | | | | | | |
| 6 | | | | | | | |
| 7 | | | | | | | |
| 8 | | | | | | | |
| 9 | | | | | | | |
| 10 | | | | | | | |

成功率: ____ / ____

## 7. 結果のまとめ

| 合格条件（仕様書 §14.3） | 結果 | 備考 |
|---|---|---|
| 1. 両PCで通常ユーザーとして起動できる | | |
| 2. TCP Simultaneous Open で接続し HELLO 検証が成功する | | |
| 3. MAIN に 127.0.0.1:50050 の LISTEN ができる | | |
| 4. `llama-cli --rpc 127.0.0.1:50050` が Worker の GPU を認識する | | |
| 5. モデルロードと推論が最後まで完了する | | |
| 6. 次のセッションも同じ P2P 接続で処理できる | | |
| 7. 再起動・瞬断後に再接続できる | | |
| 8. 開発ツールのない PC で EXE 単体で起動できる | | |
| 9. 繰り返し試験の成功率と失敗理由を記録した | | |

試験に使ったもの: llampipe EXE の SHA256（`Get-FileHash .\llampipe.exe`）、llama.cpp のバージョン、モデル、GPU、Windows のバージョン（`winver`）。

## 8. 0.2.0 の追加確認

手順 0〜7 の llampipe と ggml-rpc-server をすべて止めてから行います。

### 8-1. 短縮形

**Worker（10.34.47.55）**: `llampipe.exe` を llama.cpp のフォルダー（`ggml-rpc-server.exe` と DLL があるフォルダー）にコピーして:

```powershell
.\llampipe.exe worker 10.34.47.48 --rpc-server
```

**MAIN（10.34.47.48）**:

```powershell
.\llampipe.exe server 10.34.47.55
```

- [ ] Worker に `local IP 10.34.47.55 auto-detected`、`role=worker bind=10.34.47.55:51001 peer=10.34.47.48:52055` が出る
- [ ] MAIN に `local IP 10.34.47.48 auto-detected`、`role=server bind=10.34.47.48:52055 peer=10.34.47.55:51001` が出る
- [ ] Worker に `starting ggml-rpc-server: ...\ggml-rpc-server.exe -H 127.0.0.1 -p 50052` と `[RPC]` 付きの RPC server の出力が出る
- [ ] 両端に `[READY]`。手順2（`--list-devices`、推論）が成功する

### 8-2. `--rpc-server` の監視

| # | 操作 | 期待 |
|---|---|---|
| 8-2-1 | タスクマネージャーで `ggml-rpc-server.exe` を終了 | Worker に `ggml-rpc-server exited ...` → `restarting ggml-rpc-server in 1.0 s` → 再起動。手順2の推論が再び成功する |
| 8-2-2 | Worker の llampipe を Ctrl+C | `ggml-rpc-server.exe` も終了する（タスクマネージャーで確認） |
| 8-2-3 | Worker の llampipe を再起動し、タスクマネージャーで `llampipe.exe` を強制終了 | `ggml-rpc-server.exe` も終了する |
| 8-2-4 | `ggml-rpc-server.exe` だけを空のフォルダーにコピーし、そのフォルダーの `llampipe.exe worker 10.34.47.48 --rpc-server` を起動（任意） | DLL 不足の説明（`0xC0000135`）を表示して終了コード 1 で終了する（「システムエラー」のダイアログに DLL 名が表示されることがある） |

### 8-3. 複数 Worker（2台目の GPU PC がある場合）

2台目の Worker（例: 10.34.47.56）でも `llampipe.exe worker 10.34.47.48 --rpc-server` を起動し、MAIN で:

```powershell
.\llampipe.exe server 10.34.47.55 10.34.47.56
```

- [ ] MAIN に `--rpc 127.0.0.1:50050,127.0.0.1:50051` と `[READY] all 2 workers connected` が出る
- [ ] `llama-cli --rpc 127.0.0.1:50050,127.0.0.1:50051 --list-devices` に `RPC0` と `RPC1` が表示される
- [ ] `-ngl 99 --rpc 127.0.0.1:50050,127.0.0.1:50051` で推論が完了し、両方の Worker の GPU が使われる
- [ ] 片方の Worker の llampipe を止めると MAIN に `1 of 2 workers connected`。もう片方の接続は切れない。再起動すると `all 2 workers connected` に戻る

### 8-4. 0.1.0 との混在（任意）

Worker を 0.1.0、MAIN を 0.2.0 にして手順1のコマンド（0.1.0 の形）で接続し、手順2が成功することを確認します。

### 8-5. 結果

| 確認 | 結果 | 備考 |
|---|---|---|
| 8-1 短縮形で接続・推論できる | | |
| 8-2 `--rpc-server` の起動・再起動・終了 | | |
| 8-3 複数 Worker | | |
| 8-4 0.1.0 との混在 | | |

## うまくいかないとき

- `connect timeout` がずっと続く: 両端の `--bind` / `--peer` が互いに逆になっているか確認します。`-v` を付けて両端を起動し、試行ごとのエラーを記録してください。両端で同じ時間帯に試行が続いているのに接続しない場合、そのネットワークや Endpoint Security 製品が TCP Simultaneous Open を通していない可能性があります（llampipe は Firewall を変更しません）。
- `local bind failed: address already in use`: 前回の llampipe が残っていないか（タスクマネージャー）、`Get-NetTCPConnection -LocalPort 52001`（短縮形では `52055`）で何が使っているかを確認します。
- `local bind failed: access denied`: `netsh interface ipv4 show excludedportrange protocol=tcp` で予約範囲を確認し、範囲外のポートに変更します（両端の `--bind` / `--peer` を合わせて変更）。
- その他は README のトラブルシューティング表を参照してください。
