# OpenPdfReader: especificación de rediseño de la interfaz

Documento de trabajo para Claude Code. Maquetas de referencia, en la misma carpeta:

- `propuesta_1_marcar_oscuro.png`: herramienta con opciones, tema oscuro
- `propuesta_2_organizar_oscuro.png`: modo Organizar con selección
- `propuesta_3_lectura_claro.png`: lectura, tema claro

Las maquetas fijan disposición, jerarquía y proporciones. No hay que copiarlas píxel a píxel. Si una maqueta contradice este texto, manda el texto.

## 1. Instrucciones para Claude Code

1. Lee `CLAUDE.md` y respeta su arquitectura: `.slint` define estructura y estilo; la lógica vive en Rust.
2. Antes de editar, haz la auditoría de la fase 0 y entrégala. **No escribas código de interfaz hasta que yo la apruebe.**
3. Trabaja una fase a la vez. Al terminar cada una, compila, pasa los criterios de aceptación, muestra capturas y detente.
4. No elimines ninguna función. Todo lo que hoy se puede hacer debe seguir siendo posible, aunque cambie de lugar.
5. El diagnóstico se hizo a partir de siete capturas, sin ver el código. Los puntos marcados **[verificar]** son hipótesis: compruébalos primero y, si son falsos, dilo y descártalos.
6. Si una norma y esta especificación chocan, o Slint no permite algo, detente y pregunta.

## 2. Fundamentos y su peso

| Clave | Fuente | Peso en este proyecto |
|---|---|---|
| **WCAG** | WCAG 2.2, niveles A y AA (W3C) | Requisito medible. Es un estándar web; se aplica a escritorio según WCAG2ICT |
| **W2I** | WCAG2ICT (W3C Group Note) | Guía informativa para aplicar WCAG a software no web |
| **ISO** | ISO 9241-110:2020, principios de interacción | Principios generales, sin umbrales numéricos |
| **HIG** | GNOME Human Interface Guidelines | Convención de la plataforma principal. No es obligatoria: la app es multiplataforma y no usa GTK |
| **NN** | 10 heurísticas de Nielsen (NN/g) | Heurística de evaluación |
| **ACR** | Atajos de Adobe Acrobat | Convención del producto de referencia |
| **DIS** | Decisión de diseño de este documento | Criterio propio; se puede discutir |

Principios de ISO 9241-110 citados: 5.1 adecuación a la tarea, 5.2 autodescripción, 5.3 conformidad con las expectativas, 5.4 facilidad de aprendizaje, 5.5 controlabilidad, 5.6 robustez ante errores de uso.

No declares que la app "cumple WCAG" o "cumple ISO" como resultado de este trabajo: eso exige una evaluación completa.

## 3. Diagnóstico

Medidas en píxeles físicos sobre capturas de 1920 × 1200. Se desconoce el factor de escala del monitor.

### Prioridad alta

| # | Problema | Evidencia | Fundamento |
|---|---|---|---|
| A1 | Los botones cambian de lugar según la herramienta | "Girar a la izquierda" está en x≈811 (Select), 1036 (Markup), 1247 (Text), 998 (Image) y 468 (Organize). Undo, Redo, ☆ y Reset se desplazan igual | ISO 5.3; NN 4 |
| A2 | Cuatro alcances mezclados en una fila: herramienta, opciones de la herramienta, acciones de página e historial | Segunda fila de la barra | ISO 5.1; NN 8 |
| A3 | Tres de seis colores no se distinguen del fondo | Contra `#2B2B2B`: negro 1.15:1, morado 2.41:1, azul 2.97:1. El mínimo es 3:1 | WCAG 1.4.11 |
| A4 | Atajos de una sola tecla (V, H, U, K, T, I, S, O y secuencias F,P / F,W) | Menús Tools y View. **[verificar]** si se pueden desactivar | WCAG 2.1.4 |
| A5 | "Reset pages", de efecto amplio, está junto a Undo/Redo y con el mismo aspecto | Segunda fila. **[verificar]** si pide confirmación o se puede deshacer | ISO 5.6; NN 5 |

### Prioridad media

| # | Problema | Evidencia | Fundamento |
|---|---|---|---|
| M1 | Menú y barras consumen altura | 160 px entre menú y barras, más 34 px de barra de estado | HIG (pocos controles en la cabecera); NN 8 |
| M2 | Todos los botones pesan igual | Casi todos tienen el mismo relleno, tamaño y texto | ISO 5.2; NN 8 |
| M3 | Se muestran acciones que no aplican | Con Select y sin selección hay cinco botones atenuados en la segunda fila | NN 8 |
| M4 | La ayuda se corta | "Drag a box …" en modo Text | ISO 5.2 |
| M5 | Las flechas ▲ ▼ de búsqueda están siempre visibles, separadas por un hueco vacío, y ▼ parece un menú | Extremo derecho, fila 1 | NN 1 y 6 |
| M6 | La misma función tiene nombres distintos | Strike / Strike through; Text / Add text box; Image / Pick image; Stamp / Place a signature stamp | NN 4; idea de WCAG 3.2.4 |
| M7 | La estrella significa dos cosas, y es la única pestaña sin texto | ★ abre marcadores; ☆ marca la página | ISO 5.2; HIG (texto si el icono no se reconoce) |
| M8 | Los iconos son caracteres tipográficos | ◀ ▶ ⟲ ⟳ ☆ ▲ ▼ ↩: su peso y tamaño dependen de la fuente instalada | HIG, iconos simbólicos |
| M9 | En Organizar no se ve cómo se selecciona ni cuántas páginas hay seleccionadas | "Select pages" parece un botón. La navegación de página sigue visible | NN 1; ISO 5.2 |

### Prioridad baja

| # | Problema | Evidencia | Fundamento |
|---|---|---|---|
| B1 | La barra de estado solo muestra la ruta | Repite lo que ya da el título | NN 8 |
| B2 | Nombres internos de teclas en menús | "Alt+LeftArrow" | NN 2 |
| B3 | Interfaz en inglés en un sistema en español | Todas las capturas | ISO 5.3; NN 2 |
| B4 | El texto de la página se ve menos nítido que la interfaz | Ampliación de la captura 1. **[verificar]** si se rasteriza sin el factor de escala | ISO 5.1 |

### Lo que ya funciona y se conserva

- El contraste del texto normal: entre 5.4:1 y 11.9:1 en los elementos medidos.
- El realce de la herramienta activa (10.8:1 entre texto y relleno).
- Atajos visibles en los menús, deshacer/rehacer y miniaturas numeradas.
- `Ctrl+0` para ajustar página y `Ctrl+2` para ajustar ancho. GNOME reserva `Ctrl+0` para tamaño normal, pero aquí se sigue a Acrobat a propósito.
- La barra de menús. Es la vía completa a todas las funciones.

Nota: el texto atenuado (3.1:1) no incumple WCAG, porque los componentes inactivos están exentos. Tampoco lo hace por sí solo el borde tenue de los botones (1.28:1), ya que su texto los identifica.

## 4. Disposición objetivo

Regla central: **cada zona tiene un solo alcance y sus controles nunca cambian de posición.**

```
┌ Título del sistema: ● archivo.pdf — OpenPdfReader ─────────────────┐
├ Menú: Archivo  Edición  Ver  Página  Herramientas  Ayuda ──────────┤
├ [panel][Abrir]|[↶][↷]   [∧][ 1 ] de 67[∨][marc.]|[−][93 % ▾][+]   [Buscar]|[Organizar][Presentar]
├ Opciones de la herramienta (solo si la herramienta tiene opciones) ┤
├──────┬────────────┬────────────────────────────────────────────────┤
│ Riel │ Panel      │                                                │
│ de   │ Páginas    │                 Documento                      │
│ htas.│ Índice     │                                                │
│      │ Marcadores │                                                │
└──────┴────────────┴────────────────────────────────────────────────┘
```

Usa la decoración de ventana del sistema. No implementes una cabecera propia (DIS: la app debe integrarse también en Windows y macOS).

### 4.1 Barra principal (44 px lógicos, una sola fila)

| Zona | Contenido | Alcance |
|---|---|---|
| Inicio | Mostrar/ocultar panel, Abrir, Deshacer, Rehacer | Archivo e historial |
| Centro | Página anterior, campo de página editable, total, página siguiente, marcar página, zoom | Vista |
| Fin | Buscar, Organizar, Presentar | Búsqueda y modos |

- **Campo de página**: aceptar un número y Enter. Un valor inválido conserva la página actual y muestra el rango permitido.
- **Zoom**: el desplegable contiene Ajustar página, Ajustar ancho, Tamaño real, 50 %, 75 %, 100 %, 125 %, 150 %, 200 %, 400 %. Desaparecen los botones "Fit page" y "Fit width".
- **Atrás/Adelante** (historial de saltos): quedan en Ver y con `Alt+←/→`. Tras seguir un enlace interno, muestra un botón temporal "Volver a la página N" superpuesto al documento.
- **Aa ▾** **[verificar]**: si contiene opciones de búsqueda, va dentro de la barra de búsqueda. Si es otra cosa, dilo en la auditoría.
- Ventanas estrechas: las etiquetas de Abrir, Buscar, Organizar y Presentar pasan a icono con tooltip. Nada se recorta ni se superpone a partir de 900 px lógicos de ancho.

### 4.2 Riel de herramientas (92 px, vertical)

Seleccionar, Marcar, Texto, Imagen, Sello. Icono de 20 px con etiqueta de 12 px debajo.

- Un PDF vertical en pantalla ancha deja espacio libre a los lados y le falta altura; por eso las herramientas van al lateral (DIS).
- La HIG recomienda icono *o* texto, pero admite ambos en barras laterales. Aquí la etiqueta evita memorizar (NN 6).
- Se oculta en Organizar y en Presentar.

### 4.3 Barra de opciones (40 px)

| Herramienta | Contenido |
|---|---|
| Seleccionar | No hay barra, salvo con una anotación seleccionada (D3). Al seleccionar texto aparece junto a la selección: Copiar, Resaltar, Subrayar, Tachar, Editar texto… |
| Marcar | Resaltar / Subrayar / Tachar (exclusivos), color y nombre del color activo |
| Texto | Fuente, negrita, cursiva, tamaño, color, ayuda completa |
| Imagen | Sin imagen: "Haz clic en una imagen de la página". Con imagen: Reemplazar…, Guardar… |
| Sello | Sello activo, Administrar sellos… |

- Al aparecer o desaparecer, compensa el desplazamiento para que **la página no salte** en pantalla.
- La ayuda nunca se corta con "…". Si no cabe, pasa a una segunda línea o se acorta el texto.

### 4.4 Panel lateral (240 px por defecto, redimensionable de 180 a 400)

- Pestañas con texto: Páginas, Índice, Marcadores. Si no caben, usa icono con tooltip en **las tres**, nunca en una sola.
- Se muestra u oculta con `F9`. Recuerda ancho, pestaña y visibilidad entre sesiones.
- Número debajo de la miniatura, no encima. La página actual lleva borde de acento de 2 px y número en negrita.
- Estados vacíos: "Este documento no tiene índice", "Aún no hay marcadores. Usa Ctrl+D para marcar una página".

### 4.5 Búsqueda

`Ctrl+F` o Buscar abre una barra flotante arriba a la derecha del documento: campo, contador ("3 de 12"), anterior, siguiente, opciones, cerrar. `Esc` cierra y devuelve el foco al documento. Sin resultados: "Sin resultados para «texto»".

### 4.6 Modo Organizar

- Reemplaza riel y panel; la barra de opciones pasa a ser de selección.
- Sin selección: "Selecciona páginas para girarlas, moverlas, extraerlas o eliminarlas" y Seleccionar todo.
- Con selección: contador, Quitar selección, Girar izquierda, Girar derecha, Mover a…, Extraer…, Eliminar.
- Página seleccionada: borde de acento **y** marca de verificación, para no depender solo del color (WCAG 1.4.1).
- "Mover a…" es la alternativa a arrastrar (WCAG 2.5.7).
- "Restablecer orden y páginas…" va separada, al extremo derecho, con confirmación: "Se recuperarán el orden original y las páginas eliminadas. Los giros no cambiarán." Botones: Cancelar / Restablecer.
- Eliminar no pide confirmación si se puede deshacer; muestra "2 páginas eliminadas · Deshacer". Si no se puede deshacer, pide confirmación.

### 4.7 Menús

- **Página** es nuevo y reúne: girar, marcar página, organizar, extraer, eliminar, restablecer.
- **[verificar]** si "Rotate left/right" gira la vista o modifica el PDF. Si modifica, va en Página. No llames igual a ambas cosas.
- **Ayuda** es nuevo: Atajos de teclado, Acerca de.
- Si OCR está desactivado, explica la causa (por ejemplo, "Esta página ya contiene texto").
- Menú contextual en el documento y en las miniaturas con las acciones aplicables.

### 4.8 Barra de estado

Se elimina. La ruta pasa a Archivo > Propiedades, con "Abrir carpeta contenedora". Las tareas largas (OCR, guardar) muestran progreso y Cancelar en una franja inferior que solo existe mientras dura la tarea (NN 1; ISO 5.5). El título muestra ● si hay cambios sin guardar.

## 5. Sistema visual

### 5.1 Colores

Un solo archivo de tokens (`crates/app/ui/theme.slint`, `export global Theme`). Ningún otro `.slint` contiene colores literales, salvo los seis colores de anotación.

| Token | Oscuro | Claro | Uso |
|---|---|---|---|
| `chrome` | `#26282B` | `#F6F7F8` | Menú, barras, riel |
| `panel` | `#1F2123` | `#ECEEF0` | Panel lateral |
| `canvas` | `#3A3D41` | `#C9CDD2` | Fondo del documento |
| `field` | `#33363A` | `#FFFFFF` | Campos |
| `hover` | `#3A3E43` | `#E3E6E9` | Puntero encima |
| `selected` | `#234466` | `#CFE2F8` | Fondo de elemento activo |
| `control-border` | `#8A9099` | `#6F767F` | Bordes de campos y muestras de color |
| `divider` | `#3D4146` | `#D5D9DD` | Separadores decorativos |
| `text` | `#F2F3F5` | `#1B1D20` | Texto e iconos |
| `text-secondary` | `#B9BEC5` | `#50565E` | Texto secundario |
| `accent` | `#7DB7FF` | `#1259A8` | Foco, borde activo, selección |
| `on-accent` | `#0B1B2E` | `#FFFFFF` | Contenido sobre acento |
| `error` | `#FF9A93` | `#A8201A` | Errores |

Contrastes calculados con la fórmula de WCAG (mínimo entre los pares comprobados):

| Par | Oscuro | Claro | Requisito |
|---|---|---|---|
| `text` sobre chrome, panel, field, hover, selected | 9.05 | 12.78 | 4.5 |
| `text-secondary` sobre chrome, panel, field, hover | 5.76 | 5.91 | 4.5 |
| `accent` sobre chrome, panel, canvas, selected | 4.83 | 4.35 | 3 |
| `control-border` sobre chrome, panel, field | 3.78 | 3.95 | 3 |
| `on-accent` sobre accent | 8.34 | 6.95 | 4.5 |
| `error` sobre chrome, panel | 7.25 | 6.25 | 4.5 |

No uses `accent`, `control-border` ni `error` en otras combinaciones sin calcular antes su contraste.

- Tema por defecto: el del sistema. Opción Sistema / Claro / Oscuro en Ver.
- El tema **no** altera los colores del PDF.
- Muestras de color: círculo de 20 px dentro de un área de 32 px, con borde `control-border`. La activa lleva además un anillo `accent` de 2 px separado del relleno, y su nombre escrito.

### 5.2 Medidas (px lógicos; DIS salvo indicación)

| Elemento | Valor |
|---|---|
| Unidad de espaciado | 4; usar 4, 8, 12, 16, 24 |
| Botón de barra | 32 de alto, mínimo 32 de ancho (WCAG 2.5.8 pide 24 × 24) |
| Radio | 6 en controles, 8 en riel y ventanas emergentes |
| Icono | 16 o 20 según la zona, sin mezclar tamaños dentro de una misma barra |
| Texto | 14 general, 13 en pestañas, 12 mínimo |
| Pesos | 400 normal, 600 para título, pestaña activa y página actual |

Usa la fuente del sistema. Las maquetas usan Inter solo por conveniencia.

### 5.3 Estados de los controles

| Estado | Aspecto |
|---|---|
| Reposo | Sin relleno ni borde |
| Puntero encima | Fondo `hover` |
| Activo/seleccionado | Fondo `selected` y borde `accent` de 1 px |
| Foco de teclado | Contorno `accent` de 2 px, separado 2 px, siempre visible (WCAG 2.4.7) |
| Inactivo | Opacidad 45 %, sin reacción al puntero |

El foco y el estado activo deben distinguirse entre sí.

### 5.4 Iconos

- Un solo conjunto SVG monocromo en `assets/icons/`. Propuesta: Lucide (ISC); incluye su aviso de licencia. Cero caracteres Unicode como iconos.
- Todo botón de solo icono tiene tooltip con nombre y atajo, por ejemplo "Deshacer (Ctrl+Z)", y el mismo nombre accesible.

## 6. Teclado y accesibilidad

| Acción | Atajo | Origen |
|---|---|---|
| Ajustar página / Tamaño real / Ajustar ancho | `Ctrl+0` / `Ctrl+1` / `Ctrl+2` | ACR |
| Mostrar u ocultar panel | `F9` | HIG |
| Atajos de teclado | `Ctrl+?` | HIG |
| Menú | `F10` | HIG |
| Resultado siguiente / anterior | `Ctrl+G` / `Ctrl+Shift+G` | HIG |
| Rehacer | `Ctrl+Shift+Z` y `Ctrl+Y` | HIG / Windows |

- Conserva los atajos actuales. Los de una sola tecla necesitan una preferencia para desactivarlos (WCAG 2.1.4; Acrobat también los controla con una preferencia) y no deben actuar mientras se escribe en un campo.
- Todo es operable con teclado (WCAG 2.1.1). Orden de foco: barra principal, opciones, riel, panel, documento (WCAG 2.4.3). `F6` salta entre zonas (DIS).
- Cada control personalizado declara `accessible-role`, `accessible-label` y su estado (WCAG 4.1.2).
- Colocar un cuadro de texto debe poder hacerse con un clic, además de arrastrando (WCAG 2.5.7).
- Avisos como "Guardado" o "Sin resultados" se anuncian sin mover el foco (idea de WCAG 4.1.3).

## 7. Textos

- Todas las cadenas pasan por `@tr()`. Idioma fuente inglés, con traducción completa al español. El idioma sigue al sistema.
- Un solo nombre por función en barra, menú, tooltip y nombre accesible:

| Inglés | Español |
|---|---|
| Select | Seleccionar |
| Markup: Highlight / Underline / Strikethrough | Marcar: Resaltar / Subrayar / Tachar |
| Text | Texto |
| Image | Imagen |
| Stamp | Sello |
| Bookmarks / Add bookmark | Marcadores / Agregar marcador |
| Contents | Índice |
| Organize pages | Organizar páginas |

- "…" solo si la acción pide más datos antes de ejecutarse.
- En los menús, teclas legibles: `Alt+←`, no `Alt+LeftArrow`.
- **Sello no es firma digital.** Un sello con la imagen de una firma no equivale a una firma criptográfica. Usa "Sello de firma" y reserva "Firmar" para la función criptográfica futura.

## 8. Notas sobre Slint

Comprueba la versión en `Cargo.lock` antes de elegir la implementación:

| Función | Disponible desde |
|---|---|
| Traducciones incluidas en el binario | 1.9 |
| `icon`, `checkable`, `checked` en `MenuItem` | 1.13 |
| `KeyBinding`, `@keys(...)`, `shortcut` en `MenuItem` | 1.16 |
| Elemento `Tooltip`, `accessible-live-region` | 1.17 |

Si la versión es anterior, propón actualizar en un commit separado y espera mi aprobación. No escribas componentes propios para algo que la versión actualizada ya resuelve.

## 9. Fases y criterios de aceptación

En todas: `cargo build`, `cargo clippy -- -D warnings` y las pruebas pasan sin avisos, y no se pierde ninguna función.

**Fase 0. Auditoría (sin código).** Entrega: versión de Slint; árbol de componentes `.slint`; inventario de cada acción con su ubicación actual, su atajo y su ubicación nueva; respuesta a cada **[verificar]**; riesgos. Detente.

**Fase 1. Base visual.** `theme.slint`, iconos SVG y componentes reutilizables (botón de icono, botón conmutable, campo, muestra de color, pestaña, separador).
- [x] Sin colores literales fuera de `theme.slint`, salvo los de anotación.
- [x] Una prueba automática calcula los contrastes de la sección 5.1 y falla si bajan del requisito.
- [x] Sin caracteres Unicode usados como iconos.
- [x] Claro y oscuro funcionan y siguen al sistema.

**Entre las fases 1 y 2. Prototipo de menú (D5).** Se enseña el resultado antes de empezar la fase 2.

**Fase 2. Disposición.** Barra principal, riel, barra de opciones, panel; se elimina la barra de estado.
- [x] Ningún control de la barra principal o del riel cambia de posición al cambiar entre las cinco herramientas.
- [x] Con Seleccionar, menú y barra suman como máximo 84 px lógicos (76 si D5 acaba en un menú propio de 32 px).
- [x] La página no salta al mostrar u ocultar la barra de opciones.
- [x] Sin recortes a 900, 1280 y 1920 px lógicos de ancho.

**Fase 3. Búsqueda, Organizar y prevención de errores.**
- [x] El contador y los controles de búsqueda solo aparecen al buscar.
- [x] Se puede reordenar páginas sin arrastrar.
- [x] Restablecer orden y páginas confirma con el texto de la sección 4.6.

**Fase 4. Teclado y accesibilidad.**
- [x] Abrir, navegar, buscar, marcar, reordenar y guardar sin ratón.
- [x] Foco siempre visible en ambos temas.
- [x] Preferencia para desactivar atajos de una tecla.
- [x] Orca (Linux) lee nombre, función y estado de cada control. Los tres se declaran y se comprueban en pruebas automáticas; el usuario lo probó con Orca (29 de diciembre de 2026).

**Fase 5. Textos y nitidez.**
- [x] Interfaz completa en español e inglés, sin cadenas fuera de `@tr()`.
- [x] Página nítida con escala 100 %, 125 %, 150 % y 200 %, si B4 se confirma.

Al cerrar cada fase, actualiza `CLAUDE.md` con las decisiones tomadas y lo pendiente.

## 10. Fuera de alcance

Funciones nuevas de PDF, cambios en los motores de lectura o escritura, pestañas de varios documentos, firma digital, y animaciones más allá de transiciones cortas. No refactorices código ajeno a la interfaz.

## 11. Fuentes

- WCAG 2.2: https://www.w3.org/TR/WCAG22/
- WCAG2ICT: https://www.w3.org/TR/wcag2ict-22/
- ISO 9241-110:2020 (de pago; se citan sus principios generales): https://www.iso.org/standard/75258.html
- GNOME HIG, cabeceras: https://developer.gnome.org/hig/patterns/containers/header-bars.html
- GNOME HIG, iconos: https://developer.gnome.org/hig/guidelines/ui-icons.html
- GNOME HIG, tooltips: https://developer.gnome.org/hig/patterns/feedback/tooltips.html
- GNOME HIG, atajos: https://developer.gnome.org/hig/reference/keyboard.html
- Heurísticas de Nielsen: https://www.nngroup.com/articles/ten-usability-heuristics/
- Atajos de Acrobat: https://helpx.adobe.com/acrobat/using/keyboard-shortcuts.html
- Cambios de Slint: https://github.com/slint-ui/slint/blob/master/CHANGELOG.md

## 12. Decisiones tras la auditoría (aprobadas el 28 de diciembre de 2026)

La auditoría está en `AUDITORIA.md`. Si otra sección contradice esta, manda esta.

| # | Decisión |
|---|---|
| D1 | La barra principal mide 44 px. Menú y barra suman como máximo 84 px. Si D5 acaba en un menú propio, este mide 32 px y el límite vuelve a 76 |
| D2 | Avisos flotantes abajo. No roban el foco, se anuncian con `accessible-live-region` y no tapan la selección. Los normales se van solos; los errores se quedan hasta cerrarlos y dicen qué hacer. El progreso de las tareas largas va en su franja inferior, no en el aviso |
| D3 | Con una anotación seleccionada, Seleccionar muestra las mismas opciones que la herramienta que la creó. La página no salta al aparecer la barra |
| D4 | El cuadro de texto sigue abierto mientras el foco está en la barra de opciones. Se cierra con Esc, al hacer clic fuera o al cambiar de herramienta. Al cerrarse conserva el texto, y se puede deshacer |
| D5 | Entre las fases 1 y 2: confirmar **ejecutando la app** que el menú no se abre con el teclado, y hacer un prototipo mínimo. Debe abrirse con `F10`; recorrerse con flechas, Enter y Esc; mostrar los atajos; no recortarse en los bordes, y exponer nombre, función y estado a Orca. Comprobar si el menú actual es nativo en macOS y Windows; si lo es, conservarlo allí. Enseñar el resultado antes de la fase 2 |
| D6 | Herramientas > Reconocer texto: Esta página, Todas las páginas, Idiomas… El aviso de OCR sale una vez por documento, se puede cerrar y no aparece en páginas en blanco. El OCR nunca empieza solo |
| D7 | Edición > Preferencias, también con `Ctrl+,`. Los atajos configurables van después del rediseño; la opción de desactivar los de una sola tecla sigue en la fase 4 |
| D8 | Miniaturas de Organizar en tres tamaños, mediano por defecto; se recuerda la elección. Entra en la fase 3 |
| Restablecer | Se llama "Restablecer orden y páginas…". Confirmación: "Se recuperarán el orden original y las páginas eliminadas. Los giros no cambiarán." |

### Precisiones para la fase 2 (2026-12-28, al aprobar la fase 1)

- El panel lateral mide 240 px por defecto y sus tres pestañas llevan texto:
  Páginas, Índice y Marcadores.
- El Índice se muestra aunque esté vacío, con su mensaje.
- Los controles de texto se alcanzan con Tab sin cerrar el cuadro.
- La ventana funciona desde 900 px lógicos de ancho.

### Decisiones al cerrar la fase 2 (2026-12-28)

| Tema | Decisión |
|---|---|
| Riel | Empieza debajo de la barra principal |
| Cuadro de texto | Un clic fuera solo lo cierra; no crea otro |
| Ventana | Mínimo de 900 × 480 px lógicos |
| Zoom | Se cuenta a 96 ppp: al 100 %, 1 pt = 96/72 px lógicos. "Tamaño real" y `Ctrl+1` son el 100 %. Máximo, 600 % |
| Memoria | Ninguna página se rasteriza por encima de 128 megapíxeles. El aumento por la escala de la pantalla llega como máximo a 32. Si una página pasa de 32, solo la más visible conserva su resolución y las vecinas se quedan en 32 |
| Sitio de la barra de opciones | 40 px al inicio del documento, que se desplazan con él. A mitad del documento, la barra se superpone y la página no se mueve |
| Guardar | Ocurre fuera del hilo de la interfaz, sin botón Cancelar. Mientras tanto se puede leer, pero no editar, y la ventana no se cierra hasta que termine |
| Barra de opciones | Siempre a la derecha del panel. Si falta espacio se quitan, en este orden, la ayuda, el nombre del color y las seis muestras, que pasan a un botón con el color actual y una lista |
| Resaltado | Se multiplica con la página, en pantalla y en el PDF: el texto sigue negro. Los resaltados que ya existen en los documentos no cambian |

### Decisiones de la fase 4 (2026-12-28)

| Tema | Decisión |
|---|---|
| Búsqueda | Las coincidencias se multiplican con la página, como el resaltado. La actual lleva además un borde. Sin resultados, el contador dice "No results" |
| Barra flotante de selección | Nunca tapa el texto seleccionado y se oculta con el menú contextual |
| Organizar | Número debajo de la miniatura. Al arrastrar cerca de un borde, la cuadrícula se desplaza; Esc cancela |
| Restablecer | Se puede deshacer, y la confirmación lo dice |
| Exportar y OCR | Pueden superar los 128 megapíxeles, que son solo para la pantalla. Una página cada vez; si falta memoria, un error claro |
| Zonas de F6 | Barra principal, opciones, riel, panel, documento, búsqueda y avisos; se saltan las que no están |
| Listas | Páginas, Índice y Marcadores son una sola parada de Tab; dentro, flechas |
| Una tecla | "Use single-key shortcuts", activada por defecto. Incluye las letras, F P, F W, + y - |
| Marcar sin ratón | Desde una coincidencia de búsqueda, con Mayús+F10. No hay cursor para seleccionar texto |
| Texto del documento | Orca no puede leerlo; será un proyecto posterior al rediseño |

### Aprobación de la fase 5 (29 de diciembre de 2026)

El usuario aprobó la fase 5. Sus pruebas salieron bien: escribir con acentos, Orca, y un PDF guardado aquí y abierto en otro lector. Con ella termina el rediseño.

### Decisiones de la revisión final (2026-12-29)

| Tema | Decisión |
|---|---|
| Tamaño con el teclado | Alt+Mayús+flechas mueven 8 pt el borde derecho o el inferior del cuadro de texto o del sello seleccionado. Un cuadro nunca queda más bajo que su texto; un sello conserva sus proporciones. Mover y cambiar el tamaño seguidos son un solo paso de Deshacer |
| Rehacer al escribir | Los botones Deshacer y Rehacer de la barra responden por las palabras del cuadro que se escribe. Cualquier cambio, también el de tamaño o aspecto, vacía lo que se podía rehacer |
| Teclas sueltas en los menús | En la columna de atajos, tras una barra: `F8 / O`, `Ctrl+0 / F, P`. Desactivadas, no se muestran |
| Proteger documento | Cada campo lleva su etiqueta encima |
| Firmas digitales | Primero la advertencia. Ninguna firma lleva marca verde: saber si un certificado fue revocado exige consultar Internet, y el programa no lo hace. "El documento no cambió desde la firma" solo si la firma es correcta y cubre todo el archivo salvo ella misma |

### Decisiones de la fase 5 (2026-12-29)

| Tema | Decisión |
|---|---|
| Anotaciones e imágenes | Alt+↓ y Alt+↑ pasan a la siguiente y a la anterior; con la herramienta Imagen, recorren las imágenes. Enter abre las opciones, Mayús+F10 el menú y Supr elimina la anotación |
| Cuadros de texto y sellos | Enter coloca uno en el centro de lo visible. Las flechas lo mueven 4 pt, y con Mayús 40 pt. En un cuadro, Enter otra vez empieza a escribir. Esc termina |
| Ancho del panel | El borde es una parada de Tab: ← y → lo mueven 16 px; Inicio y Fin, a los límites |
| Idioma | Sigue al sistema; Preferencias lo cambia al instante, sin reiniciar. Un idioma no disponible usa inglés. Las ventanas del sistema (abrir, guardar, imprimir) siguen el idioma del sistema |
| Alt+letra | Inglés: F, E, V, P, T, H. Español: A, E, V, P, H, Y |
| Números | "93%" en inglés y "93 %" en español, con espacio que no se separa. Los decimales llevan punto, como en México |
| Errores | Se explican con palabras sencillas; el detalle técnico va al registro, en inglés |
| Organizar a 900 px | Girar, Mover, Extraer y Eliminar quedan en iconos con tooltip; el resto conserva su texto |
