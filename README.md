# HConsole

Web y descarga: <https://hconsole.orinocostudios.org>

Terminal para Mac en Rust (iced), con un harness propio delante de los
CLIs oficiales de Claude, Codex y Grok: cada uno corre con **su login local**,
nunca se copian tokens. SSH con el agente en local y las herramientas en el
host (`orinoco-remote`).

## Instalar

Descarga el `.dmg` desde la [web](https://hconsole.orinocostudios.org/#install)
(beta 0.1.0, solo Apple Silicon). Solo necesita los CLIs con sesión iniciada.

## Compilar desde el código

Requisitos: Rust (`rustup`), Node 20+ (`npm`), zsh, y los CLIs con sesión
iniciada en ese Mac: `claude`, `codex`, `grok` (los que vayas a usar).

```bash
git clone git@github.com:OrinocoStudios/hconsole.git
cd hconsole
npm install --prefix adapters      # adaptadores ACP de Claude y Codex
cargo build --release
./target/release/orinoco-term
```

La app busca los adaptadores en `adapters/node_modules/.bin` del repo donde
se compiló; no muevas el binario fuera del repo (o pon los adaptadores en el
`PATH`).

## Configuración

`~/.config/orinoco-term/config.toml` (opcional; sin él, valores por defecto):

```toml
[agent]
default = "claude"          # claude | codex | grok
# claude_mode = "default"   # pide permiso en cada escritura o comando

[skills]
disabled = ["hyperframes"]  # skills que nunca llegan al agente

[mcps]
enabled = ["obsidian"]      # MCP permitidos; el resto apagados

[ui]
language = "en"             # o "es": el idioma de la app
font = "Menlo"              # fuente monoespaciada instalada (avisa si no está)
font_size = 13              # 9–24

# Segunda cuenta de Claude (login una vez: CLAUDE_CONFIG_DIR=~/.claude-cuenta2 claude auth login)
# [[profiles]]
# name = "claude-2"
# agent = "claude"
# home = "~/.claude-cuenta2"

# [relay]
# order = ["claude", "claude-2", "codex"]
```

## Atajos

⌘I terminal/agente · ⌘P acciones (↑/↓ eligen, ↩ ejecuta; p. ej. `ssh <host>`) ·
⌘T pestaña · ⌘1-9 ir · ⌘W cerrar · ⌘K o `clear` limpiar · ⌘J mostrar/ocultar
agente · ⌘E ver terminal · ⌘U cuentas · ⌘Y sesiones pasadas ·
⌘G nombre y grupo de la pestaña.

En modo terminal, → acepta la sugerencia en gris (⌥→, una palabra), ⇥ completa
comandos, archivos, ramas de git, scripts y hosts SSH, y `/` lista los comandos
más usados. Las sugerencias salen del historial de zsh.

Doble clic en una pestaña la renombra; sin nombre vuelve al de su carpeta. Un
clic en un grupo lo pliega. Clic derecho o ⌘G: agrupar, mover, renombrar.
En el editor: ↩ envía, ⇧↩ nueva línea, ↑/↓ historial de comandos.
En el agente, `/switch <perfil>` mueve la sesión a otro perfil. También valen los nombres en
español: `/cambiar` y `/equipo`.

**Equipo:** `/team <tarea>` (o pedirlo con tus palabras) hace que el agente
reparta el trabajo entre tus otras cuentas, hasta tres a la vez. Los ayudantes
solo leen, se ven en el flujo y se pueden parar. Gastan la cuota de su cuenta.
Aún no funciona en pestañas SSH. En ⌘G → «Accounts allowed in the tab» se
limita qué cuentas puede usar cada pestaña, también en el relevo.
Arrastra la ventana desde la barra de arriba.

## Uso

- **Pestañas:** en la barra izquierda; cada una tiene su propia conversación
  con el agente.
- **Cuentas:** ⌘U, o un clic en la etiqueta de abajo a la derecha, elige con
  qué cuenta sigue la conversación; las nuevas usan la última elegida. Ahí
  mismo se añade otra: se abre una pestaña con su inicio de sesión y queda
  apuntada en `config.toml`.
- **Sesiones pasadas:** ⌘Y las lista, las más recientes primero; escribe para
  buscar y ↩ abre una en su pestaña, con su historial. De Claude salen también
  las que tuviste fuera de la app; de Codex y Grok, solo las de aquí.
- **Archivos:** suelta uno en la ventana y se escribe su ruta. En una pestaña
  SSH antes se sube con `scp` a `~/orinoco-uploads/` del host.
- **Al reabrir** vuelve todo como estaba: pestañas, carpetas, tarjetas,
  conversaciones y lo escrito a medias. Lo que estuviera ejecutándose no
  sigue. Se guarda en `~/.local/state/orinoco-term/workspace.json` (solo lo
  lee tu usuario); bórralo con la app cerrada para empezar de cero.

## Limitaciones

- Grok no funciona en pestañas SSH (sus herramientas correrían en el Mac).
- Los MCP de `[mcps] enabled` corren en el Mac también en sesiones SSH.
- Solo probado en macOS (Apple Silicon).

Detalles de cada agente: `specs/acp-matrix.md`.

## Instalable y web

La app se distribuye como **HConsole** (beta 0.1.0). El binario, la config y el
estado siguen llamándose `orinoco-term`.

- `tools/package-mac.sh`: crea `dist/HConsole.app` y el `.dmg` para la
  arquitectura de este Mac, y lo copia a `web/descargas/`. Lleva dentro Node y
  los adaptadores ACP; `claude`, `codex` y `grok` los pone el usuario. Sin
  `SIGN_IDENTITY` (certificado *Developer ID Application*) la firma es ad hoc y
  macOS pide autorizar la primera apertura. Falta la notarización.
- `tools/make-icon.sh`: regenera el icono y las imágenes desde `assets/logo.jpg`.
- `web/`: la landing, HTML estático. Para verla en local:
  `python3 -m http.server 4173 --directory web`
- `tools/deploy-web.sh`: publica `web/` en <https://hconsole.orinocostudios.org>
  (proyecto `hconsole` de Dokploy, ficheros en `/opt/hconsole` del VPS).
