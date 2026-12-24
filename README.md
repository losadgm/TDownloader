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

Si lo escrito no encaja claramente con nada, un modelo de IA puede proponer
títulos: se le pregunta con Intro. Solo se le envía la frase escrita. De serie no
hay ninguno; se elige en el menú, en «Modelo de IA»: un servidor propio, DeepSeek,
OpenRouter o cualquier servicio compatible con OpenAI. Ahí se elige también cuánto
razona antes de contestar.

Para servir Solar Mini 4.5 (gratuito) desde otro equipo de la red de Tailscale con
[Hermes](https://hermes-agent.nousresearch.com):

```sh
hermes auth add nous                                     # una sola vez
hermes proxy start --host 0.0.0.0                        # queda en marcha
tailscale serve --bg --https=8645 http://127.0.0.1:8645  # solo dentro de la red
cat ~/.hermes/proxy_token                                # la clave
```

En la aplicación, «Mi servidor»: dirección `https://EQUIPO.RED.ts.net:8645/v1`, esa
clave y el modelo `upstage/solar-mini-4-5:free`. Con `0.0.0.0` el proxy también
escucha en las demás redes del equipo, siempre pidiendo la clave.

La elección y las claves quedan en `modelo.json`, en la carpeta de datos. No van
cifradas, pero solo las puede leer tu usuario.

## Fichas

Cada serie se completa con su sinopsis, autores y otros títulos, y todo ello sirve
para buscar: «red son» encuentra «Superman - Hijo Rojo». Se pregunta a Wikipedia,
MangaDex, MangaUpdates, Open Library y Grand Comics Database, sin claves y al ritmo
que admite cada una. Solo sale el título de la serie, y solo de los chats donde se
comparten cómics. Se desactiva en el menú, en «Fichas de internet».

Para ver qué se encuentra de unos títulos:

```sh
cargo run -p tdl-metadata --example ficha -- "Hijo Rojo" Blacksad
```

## Partes

- `crates/core`: interpreta nombres de archivo, mantiene el índice y busca. Sin red.
- `crates/metadata`: completa las fichas preguntando a fuentes públicas.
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
