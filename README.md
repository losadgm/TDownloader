# TDownloader

Buscador y gestor de descargas de cómics sobre tus propios chats de Telegram.
Cliente no oficial: usa la API de Telegram, pero no pertenece a Telegram.

Estado: fase 1 (`crates/core`). Interpreta nombres de archivo, mantiene el índice
local y busca en él. Aún no hay interfaz ni conexión con Telegram.

```sh
cargo test                                                       # pruebas
cargo run --release --example probar -- nombres.txt              # cómo interpreta cada nombre
cargo run --release --example probar -- nombres.txt "batman 5"   # buscar en esa lista
cargo run --release --example bench -- 500000                    # rendimiento (cerca de 1 min)
```
