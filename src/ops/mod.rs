//! 運用系: プル型デプロイ・GitHub 経由のデータ同期・状態管理・認証。
pub mod auth;
pub mod deploy;
pub mod git;
pub mod github;
pub mod state;
pub mod sync;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// CI でビルドした時のコードバージョン (コード関連パスの最終コミット SHA)。ローカルビルドは "dev"
pub const CODE_SHA: &str = env!("INVEST_CODE_SHA");
pub const BUILD_TIME: &str = env!("INVEST_BUILD_TIME");
pub const LONG_VERSION: &str =
    concat!(env!("CARGO_PKG_VERSION"), " (code ", env!("INVEST_CODE_SHA"), ", built ", env!("INVEST_BUILD_TIME"), ")");
