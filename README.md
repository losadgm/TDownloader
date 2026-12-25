# TDownloader

Buscador y gestor de descargas de cómics sobre tus propios chats de Telegram.
Cliente no oficial: usa la API de Telegram, pero no pertenece a Telegram.

```sh
cargo run --release -p tdownloader                      # abrir la aplicación
cargo run --release -p tdownloader -- --demostracion    # con chats inventados
cargo test                                              # pruebas
```

En la demostración vale cualquier teléfono, el código es `12345` y la contraseña
`demo`. Con `--datos CARPETA` se usa otra carpeta de datos.

## Conectar con Telegram

Cada persona usa su propio `api_id` y su propio `api_hash`. Se sacan una sola vez en
<https://my.telegram.org>, en «API development tools», y la aplicación los pide al abrirse
por primera vez. Se cambian en la pantalla del teléfono, y quedan cifrados en
`cuenta/telegram.app`. El programa no lleva ninguno dentro.

La sesión queda en la carpeta de datos, en `cuenta/telegram.sesion`, cifrada; la clave
está en el llavero del sistema o, si no hay, en un archivo que solo puede leer tu
usuario. Al cerrar sesión se borra. De los chats que no permiten guardar su contenido no
se descarga nada.

## Qué chats se recomiendan

En «Chats», los filtros eligen de qué: cómics, libros, vídeos, música o cualquier archivo.
Para saberlo se mira el nombre de cada chat, cuántos archivos tiene de cada clase y cómo se
llaman los 50 últimos; se vuelve a mirar a la semana. Solo salen chats en los que ya estás.

Con palabras, «Recomendar» busca en Telegram qué chats tienen archivos que las lleven, y
cuántos: `batman -anime` pide unos y quita los otros. Se miran primero los que más prometen,
hasta 60 consultas, y de cada chat se cuentan como mucho 100 archivos de cada clase. Al elegir
un chat de vídeos o de música, el buscador empieza a enseñar también ese tipo de archivo.

## Qué se busca y se descarga

El botón de la derecha, sobre la lista, elige los tipos de archivo: lectura, comprimidos,
imágenes, vídeos, audio, documentos y otros. Cada uno se despliega para quedarse solo con
algunas extensiones. De serie salen los dos primeros. La primera vez que se pide un tipo
se vuelven a leer los chats elegidos, porque hasta entonces no se había guardado; quitarlo
solo lo esconde.

Con las casillas se marcan varios archivos, aunque sean de búsquedas distintas, y se
descargan a la vez. «Seleccionar todo» marca lo que sale con la búsqueda y los filtros
puestos: de cada cómic, una copia. Con más de 200 se pide confirmación.

## El modelo de IA

Es opcional, y de serie no hay ninguno. Hace tres cosas:

- **Deducir un cómic por su argumento.** Si lo escrito no encaja claramente con nada, se
  le pregunta con Intro. Se le envía solo esa frase.
- **Averiguar qué cómic es de verdad** uno que el catálogo no encuentra, o cuya portada no
  coincide con la que debería. Solo al abrirlo. Se le envían el título, lo que siga al
  número, el número y el año que se leen en el nombre del archivo, la imagen con la que se
  publicó y sus tres primeras páginas, donde suelen estar la portada y los créditos. Si el
  modelo no admite imágenes, la aplicación lee en el equipo lo que pone en la portada y le
  envía el texto; la primera vez
  baja de este repositorio [los modelos](modelos/LEEME.md) que necesita, 12 MB. La ficha muestra el
  nombre bueno y debajo el del archivo; la lista y las descargas conservan el de Telegram.
- **Completar la ficha** con lo que el catálogo no sepa: qué es, su portada o su
  argumento. La aplicación pregunta fuera con los nombres y las búsquedas que propone el
  modelo, lee las páginas y se las enseña junto con sus portadas; él las compara con la del
  archivo, dice cuáles hablan de ese cómic y lo resume.
  Si no hay ninguna, lo intenta otra vez con otras palabras. Las direcciones salen siempre
  de lo encontrado, y los autores, la editorial y el año valen solo si están escritos ahí.
  Se hace una vez por cómic y se puede repetir.

Buscar no depende de lo que sepa hacer el modelo:

| Servicio | Dónde se busca | Lo que cuesta cada búsqueda |
| --- | --- | --- |
| DeepSeek | Toda la web, con su [API de búsqueda](https://api-docs.deepseek.com/guides/search), y los catálogos abiertos | 0,00075 $ |
| OpenRouter | Toda la web, con su complemento, y los catálogos abiertos | Unos 0,02 $ |
| Cualquier otro | Catálogos abiertos: Open Library, Internet Archive y Wikipedia; para manga, MangaUpdates | Nada |

En el menú, «Modelo de IA» pide la dirección, la clave y el nombre del modelo de cualquier
servicio compatible con la API de OpenAI, y cuánto debe razonar. Con DeepSeek:
`https://api.deepseek.com` y `deepseek-flash`; cada pregunta cuesta alrededor de una décima
de céntimo, y completar una ficha, menos de un céntimo.

Ahí mismo se pone el **límite de gasto al mes**, que empieza en 0,50 $. Antes de cada
pregunta se aparta lo que podría costar como mucho, así que no se pasa. El precio lo dice
el propio servicio (OpenRouter), es el de hora punta (DeepSeek) o, si no se sabe, se supone
caro. Los modelos de tu red y los gratuitos no cuentan. Lo gastado se guarda en
`gasto.json`.

Lo demás queda en `modelo.json`, en la carpeta de datos. La clave no va cifrada, pero solo
la puede leer tu usuario.

## Fichas y portadas

La portada es la imagen del propio mensaje de Telegram: la foto, la vista previa del
enlace, la miniatura del archivo o la foto de su álbum. Si no tiene, es la primera página
del cómic; después, la imagen que encabeza varios archivos. Solo si no hay ninguna se usa
la que se encuentre en internet, y la ficha avisa de que puede no ser la de ese archivo.

### Cómo se sabe qué cómic es

El nombre del archivo solo propone. Al abrir la ficha se lee por dentro el cómic, sin
descargarlo: de un CBZ, un CBR, un CB7 o un PDF escaneado se piden a Telegram unos pocos megas, los
de las primeras páginas. Después se comprueba, por este orden:

1. Lo que el propio archivo dice de sí mismo, si lleva un `ComicInfo.xml`.
2. Si su portada es la misma que tiene en el catálogo ese número. Se comparan los dibujos
   en el equipo, sin IA. Si no coincide, se prueba con otras ediciones que se llamen igual.
3. Lo que el modelo de IA lea en la portada y en los créditos, si hay uno puesto. Lo que
   diga se busca en el catálogo y en internet, y se vuelven a comparar las portadas.

La ficha dice cuánto hay que creerla:

| Aviso | Por qué |
| --- | --- |
| Es este | Coincide la portada, o lo dice el archivo |
| Probablemente es este | En la portada pone ese título, pero no se ha encontrado la misma |
| Puede no ser este | Solo coincide el nombre |
| Muy probablemente está mal identificado | Se ha visto su portada, y es otra |

Si de un cómic hay varias copias, se comparan también entre sí. La que tenga otra portada
queda marcada como otro cómic.

Si el archivo tiene contraseña, se busca en el mensaje, en los que lo encabezan y en el resto
del chat. Si no aparece, la ficha la pide. La que funcione se enseña en la ficha, se recuerda
para los demás archivos de ese chat y no sale del equipo; se guarda sin cifrar, en la carpeta
de datos. Vale para ZIP, RAR y 7z, pero no para PDF.

No se puede mirar dentro de los enlaces, ni de un archivo compacto si la portada está
demasiado lejos del principio. Lo leído queda en la carpeta de datos, en `portadas`, y no se
vuelve a pedir.

Al pulsar un cómic se ve qué número es exactamente, con su portada, fecha, páginas,
autores y personajes. Lo da [Grand Comics Database](https://www.comics.org/), que
cataloga más de dos millones y medio de números de todo el mundo; para el manga se
usa además MangaDex, que tiene las portadas de cada tomo.

El catálogo admite 30 consultas por hora sin cuenta y 2.000 al día con una gratuita
([crear cuenta](https://www.comics.org/accounts/register/)), que se pone en el menú, en
«Catálogo de cómics». Se guarda la clave que da, no la
contraseña. Las portadas quedan en la carpeta de datos, en `portadas`.

De Wikipedia, MangaUpdates y Open Library salen otros títulos y argumentos, que
sirven para buscar: «red son» encuentra «Superman - Hijo Rojo».

A los catálogos solo se les envían el título, el número y el año, o el nombre que les dan el
propio archivo, el catálogo o la IA. Se desactiva en el menú, en «Fichas y portadas de internet».

Para ver qué cómic se cree que es cada archivo:

```sh
cargo run -p tdl-metadata --example ficha -- CARPETA "Blacksad 02.cbr" "Akira 03.cbz"
```

## Instalar y actualizar

Cada versión está en [Publicadas](https://github.com/losadgm/TDownloader/releases/latest):

- **Windows y macOS**: el programa suelto, que se abre sin instalar nada. No va firmado, y
  el sistema avisa la primera vez.
- **Debian, Ubuntu y derivadas**: el `.deb`, con `sudo apt install ./tdownloader_*_amd64.deb`.
- **Otros Linux**: `tdownloader-linux-x86_64`, tras darle permiso de ejecución.

Al abrirla y cada hora, la aplicación mira si hay versión nueva. El programa suelto se
actualiza solo, y la nueva se usa al volver a abrirlo. Con el `.deb` hace falta la
contraseña del sistema: avisa en el escritorio y se instala al pulsar el aviso o desde el
menú. No necesita cuenta de GitHub.

## Publicar una versión

1. Cambiar `version` en `Cargo.toml` y contar lo nuevo en `CHANGELOG.md`.
2. `git commit`, `git tag vX.Y.Z` y `git push origin main vX.Y.Z`.

GitHub compila y prueba en Linux, Windows y macOS, y publica solo si todo va bien.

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
# Cuánto aciertan los nombres difíciles con un modelo; gasta unas décimas de céntimo
MODELO=…/modelo.json CLAVE=…/catalogo.clave \
  cargo test -p tdownloader --lib nombre_real -- --ignored --nocapture
# Cuánto acierta la búsqueda por argumento, sin modelo
cargo test -p tdl-core --test synopsis -- --nocapture
# Recorrido automático de la aplicación con capturas
xvfb-run cargo run --profile medir -p tdownloader --example capturas -- CARPETA
```

La interfaz se dibuja con la CPU. Con `--features gpu` usa OpenGL.

Atajos: Ctrl+F o Ctrl+L van al buscador; Ctrl con +, - y 0 cambia el tamaño.

Los iconos de `crates/app/ui/icons` son de adwaita-icon-theme, del proyecto GNOME
(CC-BY-SA-3.0 o LGPL-3).
