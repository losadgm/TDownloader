# TDownloader

Buscador y gestor de descargas de cómics sobre tus propios chats de Telegram.
Cliente no oficial: usa la API de Telegram, pero no pertenece a Telegram.

Estado: fase 2. La aplicación completa funciona contra un Telegram simulado;
la conexión real llega en la fase 5 del plan.

```sh
cargo run --release -p tdownloader     # abrir la aplicación (modo demostración)
cargo test                             # pruebas
```

En la demostración vale cualquier teléfono, el código es `12345` y la contraseña
`demo`. Los datos quedan en la carpeta de datos del usuario, bajo
`tdownloader/demostracion`; con `--datos CARPETA` se usa otra.

## Preguntar por el argumento

Si lo escrito no encaja claramente con nada, Intro se lo pregunta a un modelo de
IA, que propone títulos. Solo se le envía la frase escrita. Se elige en el menú,
en «Modelo de IA»:

- Gratis: Solar Mini 4.5 a través de [Hermes](https://hermes-agent.nousresearch.com),
  instalado y con la sesión iniciada una vez con `hermes auth add nous`.
- DeepSeek, OpenRouter o cualquier servicio compatible con OpenAI, con su clave;
  también uno local, como Ollama, sin ella.

La elección y las claves quedan en `modelo.json`, en la carpeta de datos. No van
cifradas, pero solo las puede leer tu usuario.

## Partes

- `crates/core`: interpreta nombres de archivo, mantiene el índice y busca. Sin red.
- `crates/telegram`: acceso, ingesta, descargas y el Telegram simulado.
- `crates/app`: la ventana, en Slint. Comparte diseño con YT-MPV: `ui/theme.slint`,
  `ui/widgets.slint` y `src/theme` vienen de allí, y conviene llevar los retoques
  de uno a otro.

## Herramientas

```sh
# Cómo se interpreta una lista de nombres, y buscar en ella
cargo run --release -p tdl-core --example probar -- nombres.txt
cargo run --release -p tdl-core --example probar -- nombres.txt "batman 5"
# Rendimiento con 500.000 archivos (cerca de 1 min)
cargo run --release -p tdl-core --example bench -- 500000
# Cuánto acierta la búsqueda por argumento, sin modelo
cargo test -p tdl-core --test synopsis -- --nocapture
# Recorrido automático de la aplicación con capturas
xvfb-run cargo run --profile medir -p tdownloader --example capturas -- CARPETA
```

La interfaz se dibuja con la CPU. Con `--features gpu` usa OpenGL.

Atajos: Ctrl+F o Ctrl+L van al buscador; Ctrl con +, - y 0 cambia el tamaño.

Los iconos de `crates/app/ui/icons` son de adwaita-icon-theme, del proyecto GNOME
(CC-BY-SA-3.0 o LGPL-3).
