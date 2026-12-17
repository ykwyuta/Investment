// ビルド情報の埋め込み。CI では INVEST_CODE_SHA / INVEST_BUILD_TIME を設定してビルドする。
fn main() {
    for key in ["INVEST_CODE_SHA", "INVEST_BUILD_TIME"] {
        println!("cargo:rerun-if-env-changed={key}");
        let v = std::env::var(key).unwrap_or_else(|_| "dev".into());
        println!("cargo:rustc-env={key}={v}");
    }
}
