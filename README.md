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
hay ninguno: en el menú, «Modelo de IA» pide la dirección, la clave y el nombre del
modelo de cualquier servicio compatible con la API de OpenAI, y cuánto debe razonar.

Para servir Solar Mini 4.5 (gratuito) desde otro equipo de la red de Tailscale con
[Hermes](https://hermes-agent.nousresearch.com):

```sh
hermes auth add nous                                     # una sola vez
hermes proxy start --host 0.0.0.0                        # queda en marcha
tailscale serve --bg --https=8645 http://127.0.0.1:8645  # solo dentro de la red
cat ~/.hermes/proxy_token                                # la clave
```

En la aplicación: dirección `https://EQUIPO.RED.ts.net:8645/v1`, esa
clave y el modelo `upstage/solar-mini-4-5:free`. Con `0.0.0.0` el proxy también
escucha en las demás redes del equipo, siempre pidiendo la clave.

Todo queda en `modelo.json`, en la carpeta de datos. La clave no va cifrada, pero solo
la puede leer tu usuario.

## Fichas y portadas

Al pulsar un cómic se ve qué número es exactamente, con su portada, fecha, páginas,
autores y personajes. Lo da [Grand Comics Database](https://www.comics.org/), que
cataloga más de dos millones y medio de números de todo el mundo; para el manga se
usa además MangaDex, que tiene las portadas de cada tomo.

El catálogo admite 30 consultas por hora sin cuenta y 2.000 al día con una gratuita,
que se pone en el menú, en «Catálogo de cómics». Se guarda la clave que da, no la
contraseña. Las portadas quedan en la carpeta de datos, en `portadas`.

De Wikipedia, MangaUpdates y Open Library salen otros títulos y argumentos, que
sirven para buscar: «red son» encuentra «Superman - Hijo Rojo».

A internet solo salen el título, el número y el año. Se desactiva en el menú, en
«Fichas y portadas de internet».

Para ver qué cómic se cree que es cada archivo:

```sh
cargo run -p tdl-metadata --example ficha -- CARPETA "Blacksad 02.cbr" "Akira 03.cbz"
```

## Partes

- `crates/core`: interpreta nombres de archivo, mantiene el índice y busca. Sin red.
- `crates/metadata`: identifica los cómics y baja sus portadas de fuentes públicas.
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
