# 変更履歴

## 0.4.0 (.NET)

データ転送の重大なバグを修正。Rust 版と同等の動作に復帰。

### 修正

- **Relay セッション管理の修正**: `Task.WhenAny` を `Task.WhenAll` に変更。
  以前は片方向が完了するともう片方向をキャンセルしていたため、
  ローカルクライアントがリクエスト送信後に半閉じすると、
  RPC サーバーからのレスポンス（モデルデータ等）が受信される前に
  セッションが強制終了していた。
- **フレーム送信の最適化**: ヘッダとペイロードを単一の `WriteAsync` で送信。
- **FrameReader の導入**: 固定 64 KiB バッファを再利用し、フレームごとの
  アロケーションを削減（Rust の `FrameReader` と同等）。
- **アイドリング中の P2P 監視**: server がローカルクライアントを待っている間も
  P2P 接続の切断を検知するように修正（Rust の `tokio::select!` と同等）。

## 0.3.0 (.NET)

.NET 11 (C#) への全面書き換え。

### 追加

- **.NET 11 実装**: Rust から C# への全面書き換え。単一 EXE (`llampipe.exe`)
- **UAC プロンプトなし**: `asInvoker` マニフェストで標準ユーザー権限で動作
- **llama.cpp 自動ダウンロード**: 短縮形 `worker <MAIN_IP>` で `ggml-rpc-server` が無い場合、最新の Windows x64 CPU ビルドを GitHub Releases から自動取得・展開・起動
  - キャッシュ: `%LOCALAPPDATA%\llampipe\llama.cpp\`
- **短縮形 CLI**: `llampipe worker <MAIN_IP>` / `llampipe server <WORKER_IP>`
- **複数 Worker 対応**: 1 つの server で複数台の Worker に接続
- **RPC server 監視**: `--rpc-server` で起動・再起動・終了管理（Windows Job Object）

### 維持（0.2.0 からの機能）

- TCP Simultaneous Open（P2P 直接接続、リレー不要）
- HELLO ハンドシェイク、フレームプロトコル（OPEN/DATA/FIN）
- 0.1.0 のコマンドライン形式との互換性
- IP자동検出、ポート自動導出

## 0.2.0 (Rust)

短縮形 CLI、複数 Worker、`--rpc-server` を追加。

## 0.1.0 (Rust)

最初のリリース。TCP Simultaneous Open トンネル。
