# Novedades

## Sin publicar

- Se elige de qué se recomiendan chats: cómics, libros, vídeos, música o cualquier archivo.
- También con palabras: `batman -anime` busca en tus chats los que tienen archivos de lo
  primero, sin contar lo segundo, y dice cuántos hay en cada uno.
- Si un cómic se comprobó sin ver su portada o sin consultas de sobra, se vuelve a comprobar
  al abrirlo otra vez, en vez de quedarse mal identificado.
- Dos cómics con la misma serie y número pero distinto subtítulo se comprueban por separado.
- Contraseñas: se encuentra la de cada archivo aunque en el chat haya muchas, y un fallo de
  red ya no se toma por una contraseña equivocada.
- Al activar un tipo de archivo nuevo ya no faltan los que iban con un enlace.
- Al quitar un chat y añadir otro ya no se mezclan sus portadas ni lo marcado.

## 0.4.0

- Los cómics se identifican por lo que llevan dentro, y no solo por su nombre. Al abrir la
  ficha se leen sus primeras páginas, sin descargarlo, y se compara la portada con la del
  catálogo. Vale con CBZ, CBR, CB7 y PDF escaneados.
- También se abren los que tienen contraseña, si está escrita en el chat. Si no, se escribe en
  la ficha una vez y vale para los demás de ese chat.
- La ficha dice cuánto hay que creerla, y avisa si muy probablemente está mal identificada.
- Si no hay imagen en el chat, la portada es la primera página del propio archivo.
- El modelo de IA ve también la página de créditos, con el título, el número y el año en
  letra pequeña.
- Las copias de un cómic se comparan entre sí: la que tiene otra portada queda marcada.
- Se eligen los tipos de archivo: lectura, comprimidos, imágenes, vídeos, audio,
  documentos y otros. Cada uno se despliega para elegir extensiones concretas.
- Casillas para descargar varios a la vez, y «Seleccionar todo» para lo que sale con la
  búsqueda y los filtros puestos.
- La portada del chat manda siempre. La de internet solo sale si no hay otra, y la ficha
  lo avisa. Dos cómics distintos que se llaman igual ya no comparten portada en la lista.
- Apariencia clara, oscura o como el sistema, en el menú.
- En Windows y macOS ya no se ve oscura cuando el sistema está en claro.
- «Abrir» y «Abrir su carpeta» ya no tienen el mismo icono.
- Buscar y recorrer la lista es bastante más rápido donde hay muchos «zip» y «rar».

## 0.3.0

- Cada persona pone su `api_id` y su `api_hash` al abrir la aplicación por primera vez.
- Conexión con tu cuenta de Telegram: teléfono, código y verificación en dos pasos.
  La sesión se guarda cifrada, con la clave en el llavero del sistema.
- Lee tus chats, recomienda los que tienen cómics y descarga de ellos. Se puede buscar
  sin conexión en lo ya recogido.
- La portada es la imagen con la que se publicó el cómic o el enlace; si no tiene, la del
  catálogo.
- El modelo de IA reconoce también títulos que no aparecen en el catálogo, por mal
  escritos o traducidos.
- Al abrir un cómic que no está en el catálogo, o que no tiene portada o argumento, se
  busca en internet con ayuda del modelo de IA, sea cual sea. Solo gasta en lo que se abre.
- La ficha muestra el nombre de verdad del cómic y debajo el de su archivo. La lista
  muestra siempre el del archivo, tal como está en Telegram.
- Para saber qué cómic es, el modelo de IA ve su portada y la compara con las de lo que se
  encuentra. Si no admite imágenes, se lee en el equipo lo que pone y se le cuenta. Un código
  como nombre ya no se toma por una serie.
- Un archivo que se llama solo «24.cbr» va directo a su portada, sin gastar consultas del
  catálogo.
- Ya no se da por bueno otro cómic solo porque coincida el número, y al descartar una
  ficha no se vuelve a buscar con el nombre descartado.
- Al elegir un modelo o subir el límite de gasto, la ficha abierta se busca enseguida.
- Si se cierra la sesión desde otro dispositivo, las descargas quedan en pausa.
- Las imágenes, los vídeos y los textos sueltos ya no salen como cómics. Una imagen suelta
  sirve de portada a los archivos que la siguen.
- Dos archivos que se llaman solo «0.cbr» ya no se toman por el mismo cómic.
- Se entienden mejor los nombres que empiezan por un puesto, un intervalo o una fecha, y
  los firmados con «@canal». El índice que ya hubiera se pone al día al abrir.
- La ficha y las descargas tienen cada una su botón, y se alterna entre ellas.
- La barra de la lista mide desde el principio todo lo que hay, y se puede saltar a
  cualquier parte: lo de alrededor se lee antes de llegar.
- Tras encontrar los archivos, para leer las sinopsis de un canal solo se piden los
  mensajes que faltan, y no el canal entero otra vez.
- Marcar y desmarcar chats deprisa ya no deja alguno a medio leer.
- Límite de gasto mensual para el modelo, junto a su elección: 0,50 $ de serie.
- Se actualiza sola, sin cuenta ni programas de GitHub. Con el paquete `.deb` sigue
  pidiendo permiso.
- La demostración sigue disponible con `--demostracion`.

## 0.2.0

- Se actualiza sola: avisa en el escritorio cuando hay versión nueva y se instala
  desde el menú.
- Cuando el catálogo de cómics agota sus consultas, la ficha lleva directamente a
  poner una cuenta gratuita.
- Las portadas llegan también a la lista al hojear, y de cada serie llegan las de todos
  los números que tienes con las mismas consultas.

## 0.1.0

- Buscador, gestor de descargas y fichas con portada, sobre un Telegram simulado.
