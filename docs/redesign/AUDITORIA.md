# Fase 0: auditoría de la interfaz

Fecha: 2026-12-28. Código revisado: `ce7c849`. Especificación: `REDISENO_UI.md`.
Es una lectura del código; no se ha cambiado nada de la interfaz.
**Estado: aprobada el 28 de diciembre de 2026, con ajustes en D1, D2, D5, D6, D7 y D8.** La
sección 1 guarda las propuestas originales; lo decidido está en la sección 12 de
`REDISENO_UI.md`, y es lo que vale.

## 1. Propuestas presentadas

| # | Asunto | Propuesta |
|---|---|---|
| D1 | **La altura de 76 px no sale.** El menú de Slint mide 40 px fijos y la barra propuesta 44: suman 84 | Barra de 36 px con botones de 32. Suma 76 |
| D2 | **Avisos.** La barra de estado recibe texto desde 54 puntos del código, y al quitarla el documento solo da sitio a las tareas largas | Aviso flotante abajo, sin tomar el foco. Los normales se van solos; los errores se quedan hasta cerrarlos. Se eliminan los que repiten lo que ya se ve, como la ruta |
| D3 | **Seleccionar no tiene barra de opciones**, pero una anotación seleccionada sí necesita controles | Texto seleccionado: barra junto a la selección, como pide el documento. Anotación seleccionada: barra de opciones con lo que le corresponde. Sin nada seleccionado: ninguna barra |
| D4 | **Teclado y cuadro de texto.** Hoy el cuadro se cierra al perder el foco, así que sus botones no pueden usarse con Tab | El cuadro sigue abierto mientras el foco esté en la barra de opciones; se cierra con Esc, al hacer clic fuera o al cambiar de herramienta |
| D5 | **El menú de Slint no se puede abrir con el teclado** (ni `F10` ni `Alt`) | `F10` abre un menú propio con las mismas entradas, basado en el menú contextual de Slint, que sí admite flechas. Hay que probarlo antes de darlo por bueno |
| D6 | **OCR no aparece en la disposición nueva**, y hoy son cinco controles en la barra | Herramientas > Reconocer texto: Esta página, Todas las páginas, Idiomas… En una página escaneada, un aviso con el botón "Reconocer texto". El progreso va en la franja inferior |
| D7 | **Settings con atajos configurables** (petición del 28 de diciembre) | Edición > Preferencias. En la fase 4: tema, idioma y atajos de una tecla. Los atajos configurables, justo después del rediseño: Slint permite crearlos en ejecución |
| D8 | **"Miniaturas ▾" con − y +** sale en la maqueta de Organizar, pero no en el texto, y hoy el tamaño es fijo | Añadirlo en la fase 3 con tres tamaños. Hasta entonces, los controles se ven inactivos |

## 2. Puntos marcados [verificar]

| Punto | Resultado |
|---|---|
| A4, atajos de una tecla | **Cierto.** No se pueden desactivar. Ya se ignoran al escribir, al presentar, al organizar y con un diálogo abierto |
| A5, "Reset pages" | **Cierto en parte.** No confirma, pero se deshace con Ctrl+Z. Solo recupera el orden y las páginas eliminadas: **no** deshace los giros. El diálogo debe decirlo así |
| "Aa ▾" | Son las opciones de búsqueda. Van en la barra de búsqueda |
| "Rotate left/right" | Gira la página actual, o la selección en Organizar, y **se guarda en el PDF**. Va en Página |
| B4, nitidez | **Cierto.** La página se dibuja sin el factor de escala del monitor; solo Presentar lo usa. Afecta también a miniaturas, Organizar y vistas previas de enlaces |

El resto del diagnóstico coincide con el código, con dos matices:

- **A3:** hay **dos** paletas de seis colores, no una. En tema claro también fallan otros: naranja de línea (2.32:1) y los seis de resaltado (entre 1.18:1 y 2.07:1). El borde `control-border` lo resuelve en ambos temas. Hacen falta 12 nombres de color.
- **B2:** "Alt+LeftArrow" lo escribe Slint y no se puede cambiar. Solución: no declarar el atajo en esa entrada, escribir `Alt+←` en su título, como ya se hace con "Fit page (F, P)", y atender la tecla aparte.

## 3. Slint 1.17.1

Está todo lo que pide la sección 8: traducciones incluidas, `Tooltip`, `accessible-live-region`, iconos en menús y `@keys`. No hay que actualizar.

Límites encontrados:

- **MenuBar:** altura fija de 40 px y colores del estilo de Slint. Sigue el tema claro u oscuro, pero puede no coincidir exactamente con `chrome`.
- **Atajos en menús:** una entrada no puede depender del foco del teclado, o el menú abierto deja de responder. Es una limitación ya conocida en el proyecto.
- **Tooltip:** reacciona al puntero. Para quien usa teclado, el nombre tiene que estar también en `accessible-label`.

## 4. Componentes actuales

4629 líneas en 9 archivos. Ninguna cadena usa `@tr()`.

| Archivo | Líneas | Colores literales | Propiedades accesibles | Destino |
|---|---|---|---|---|
| `app.slint` (`AppWindow`: menús, teclas, 6 diálogos) | 1787 | 48 | 0 | Se separan los diálogos; menús nuevos |
| `canvas.slint` (`PageCanvas`, inicio, formularios) | 1070 | 51 | 0 | Se conserva; colores a `Theme` |
| `toolbar.slint` (`ToolBar`, `Swatch`, `QuietButton`, `Divider`) | 839 | 24 | 10 | Se divide en barra principal, riel, opciones y búsqueda |
| `sidebar.slint` (`Sidebar`) | 369 | 28 | 0 | Pestañas con texto, ancho variable |
| `stamp_library.slint` (`StampLibrary`, `StampEntry`) | 228 | 13 | 0 | Se conserva; colores a `Theme` |
| `organizer.slint` (`OrganizerGrid`) | 160 | 8 | 0 | Marca de verificación, número debajo |
| `font_picker.slint` (`FontPicker`) | 87 | 6 | 3 | Se conserva; debe poder usarse con teclado |
| `password_field.slint` (`PasswordField`) | 69 | 5 | 0 | Se conserva; nombre accesible en el ojo |
| `statusbar.slint` (`StatusBar`) | 20 | 2 | 0 | Desaparece (D2) |

Caracteres usados como iconos: ◀ ▶ ▲ ▼ ▾ ↩ ⟲ ⟳ ★ ☆ ✕ ✓ − + 👁 📌 🔏 🔒 🖼 ✏️ ⚠.

## 5. Inventario de acciones

"—" significa que no tiene atajo. **Negrita** marca lo nuevo. Barra = barra principal.

### Archivo

| Acción | Hoy | Atajo | Ubicación nueva |
|---|---|---|---|
| Abrir | Barra, File | Ctrl+O | Barra, Archivo |
| Abrir reciente, fijar reciente | Inicio | — | Igual |
| Guardar / Guardar como | File | Ctrl+S / Ctrl+Shift+S | Archivo |
| Exportar página como imagen | File | Ctrl+E | Archivo |
| Combinar con otros PDF | File | — | Archivo |
| Imprimir | File | Ctrl+P | Archivo |
| Proteger | File | — | Archivo |
| Firmas digitales | File | — | Archivo |
| Ruta del archivo | Barra de estado | — | **Archivo > Propiedades, con Abrir carpeta contenedora** |
| Salir | File | Ctrl+Q | Archivo |

### Edición y búsqueda

| Acción | Hoy | Atajo | Ubicación nueva |
|---|---|---|---|
| Deshacer / Rehacer | Barra, Edit | Ctrl+Z / Ctrl+Y, Ctrl+Shift+Z | Barra, Edición |
| Copiar | Edit | Ctrl+C | Edición, barra de selección, **menú contextual** |
| Resaltar selección | Barra, Edit | Ctrl+H | Edición, barra de selección |
| Subrayar o tachar la selección | No existe directamente | — | **Barra de selección** |
| Editar texto | Barra, Edit ("Replace text") | Ctrl+T | Edición, barra de selección |
| Reemplazar imagen / Guardar imagen | Barra, Edit | — | Opciones de Imagen, Edición |
| Eliminar anotación | Barra, Edit | Supr | Barra de opciones, Edición, **menú contextual** |
| Buscar | Barra, Edit | Ctrl+F | Barra (abre la búsqueda), Edición |
| Siguiente / anterior | Barra, Edit | F3 / Shift+F3; Intro y flechas en el campo | Barra de búsqueda, Edición, **Ctrl+G / Ctrl+Shift+G** |
| Mayúsculas, palabras completas, acentos | Barra, "Aa ▾" | — | Barra de búsqueda |
| Preferencias | No existe | — | **Edición** (D7) |

### Ver

| Acción | Hoy | Atajo | Ubicación nueva |
|---|---|---|---|
| Página anterior / siguiente | Barra | ←, RePág / →, AvPág | Barra |
| Primera / última página | Solo teclado | Inicio / Fin | Igual, **más Ver** |
| Ir a una página | No existe | — | **Campo de la barra** |
| Acercar / Alejar | Barra, View | Ctrl++ / Ctrl+-, + / -, Ctrl+rueda | Barra, Ver |
| Ajustar página / ancho | Barra, View | Ctrl+0, F P / Ctrl+2, F W | Desplegable de zoom, Ver |
| Tamaño real y porcentajes | No existe | — | **Desplegable de zoom, Ctrl+1** |
| Dos páginas | View | — | Ver |
| Atrás / Adelante | Barra (Atrás), View | Alt+← / Alt+→ | Ver, **"Volver a la página N"** |
| Desplazar | Solo teclado | ↑ / ↓ | Igual |
| Mostrar panel | No existe | — | **Barra, Ver, F9** |
| Tema | No existe | — | **Ver** |
| Presentar | Barra, View | F5, Esc para salir | Barra, Ver |

### Página

| Acción | Hoy | Atajo | Ubicación nueva |
|---|---|---|---|
| Girar a la izquierda / derecha | Barra, View | Ctrl+← / Ctrl+→ | Página, barra de Organizar |
| Marcar página | Barra, Tools | Ctrl+D | Barra, Página |
| Ir a un marcador / quitarlo | Panel | — | Panel |
| Organizar | Barra, View | F8, O | Barra, Página |
| Extraer | File; barra de Organizar | — | Página, barra de Organizar |
| Eliminar | Edit, ✕ en miniatura, barra de Organizar | Supr | Página, barra de Organizar, **menú contextual** |
| Mover | Arrastrar miniatura | — | Igual, **más "Mover a…"** |
| Seleccionar todo / varias | Organizar | Ctrl+A; Ctrl y Shift+clic | Barra de Organizar |
| Quitar selección | No existe directamente | — | **Barra de Organizar** |
| Restablecer | Barra, Edit | — | Página, extremo de la barra de Organizar, **con confirmación** |

### Herramientas

| Acción | Hoy | Atajo | Ubicación nueva |
|---|---|---|---|
| Seleccionar, Texto, Imagen, Sello | Barra, Tools | V, T, I, S | Riel, Herramientas |
| Marcar: Resaltar, Subrayar, Tachar | Barra, Tools | H, U, K | Riel, opciones, Herramientas |
| Color de la marca | Barra | — | Opciones, con nombre |
| Cambiar color de una marca hecha | Barra | — | Opciones (D3) |
| Fuente, tamaño y color del texto | Barra | — | Opciones |
| Negrita, cursiva, subrayado | Barra | Ctrl+B, Ctrl+I, Ctrl+U | Opciones |
| Editar un cuadro de texto | Barra | Doble clic | Opciones (D3), doble clic |
| Mover y redimensionar anotación | Arrastrar | — | Igual, **más flechas del teclado** |
| Elegir y administrar sellos | Barra, Tools | — | Opciones de Sello, Herramientas |
| Sello más pequeño / más grande | Barra | — | Opciones de Sello |
| OCR: página, todas, idiomas, cancelar | Barra, Tools | — | D6 |
| Rellenar formularios, seguir enlaces | Documento | — | Igual |
| Atajos de teclado, Acerca de | No existe | — | **Ayuda, Ctrl+?** |

`F6`, `F9`, `F10`, `Ctrl+1`, `Ctrl+G` y `Ctrl+?` están libres: no chocan con ningún atajo actual.

## 6. Riesgos

| Riesgo | Cómo se controla |
|---|---|
| **Nitidez y lentitud.** A 200 % cada página tiene cuatro veces más píxeles, y ocupa cuatro veces más memoria | Medirlo con un documento pesado antes de cerrar la fase 5 |
| **La página salta** al aparecer la barra de opciones | Compensar el desplazamiento en Rust y comprobarlo con capturas antes y después |
| **Posiciones del puntero.** El riel y el panel variable mueven el documento | Los cálculos ya parten del tamaño real del documento; repetir las pruebas de selección, enlaces y tiradores |
| **Perder una función al mover controles** | Repasar la sección 5 al cerrar cada fase |
| **Foco del teclado.** Es donde más fallos ha habido hasta ahora | Fase 4 aparte, con pulsaciones simuladas en cada estado |
| **Lector de pantalla y teclas muertas.** No puedo simularlos | Te daré los pasos para probar Orca |

## 7. Ajustes a las fases

Se mantiene el orden del documento, con estos cambios:

1. **Fase 1:** también los 12 nombres de color.
2. **Fase 2:** los avisos (D2) y el sitio del OCR (D6) entran aquí, porque se elimina la barra de estado y la segunda fila.
3. **Fase 2:** los textos nuevos se escriben ya con `@tr()`; la traducción se completa en la fase 5.
4. **Fase 4:** probar el menú con `F10` (D5) al principio. Si no funciona, me detengo y te pregunto.
5. **Después del rediseño:** atajos configurables, y luego la búsqueda avanzada.
