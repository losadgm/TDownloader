use std::path::Path;

fn main() {
    let config = slint_build::CompilerConfiguration::new().with_style("fluent".into());
    slint_build::compile_with_config("ui/app.slint", config).expect("la interfaz no compila");
    credentials();
}

/// Lo que identifica la aplicación ante Telegram queda dentro del programa. Sale de
/// `credenciales.toml` o, en GitHub, de sus secretos. Sin ello, solo hay demostración.
fn credentials() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../credenciales.toml");
    println!("cargo:rerun-if-changed={}", file.display());
    let text = std::fs::read_to_string(file).unwrap_or_default();
    let written = |key: &str| {
        text.lines().find_map(|l| {
            let (k, v) = l.split('#').next()?.split_once('=')?;
            (k.trim() == key).then(|| v.trim().trim_matches(['"', '\'']).to_owned())
        })
    };
    let [id, hash] = ["api_id", "api_hash"].map(|key| {
        let var = format!("TDL_{}", key.to_uppercase());
        println!("cargo:rerun-if-env-changed={var}");
        let set = std::env::var(&var).ok().filter(|v| !v.is_empty());
        set.or_else(|| written(key)).unwrap_or_default()
    });
    if id.is_empty() && hash.is_empty() {
        return;
    }
    // Sin decir lo que hay escrito: esto acaba en registros.
    assert!(
        id.parse::<i32>().is_ok_and(|n| n > 0),
        "api_id tiene que ser un número"
    );
    assert!(
        hash.len() == 32 && hash.chars().all(|c| c.is_ascii_hexdigit()),
        "api_hash tiene que tener 32 letras y números"
    );
    println!("cargo:rustc-env=TDL_ID={id}");
    println!("cargo:rustc-env=TDL_HASH={hash}");
}
