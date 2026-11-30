# cache-sentinel

Agente ultraligero en Rust para limpieza periódica de cachés en Windows.

## Características

- **Configuración declarativa** en [`config/cleanup_targets.json`](config/cleanup_targets.json): objetivos agrupados por categoría (`dev`, `gpu`, `gaming`, `browsers`, `media`).
- **Estrategias de limpieza**:
  - `directory_contents`: vacía el contenido de las rutas configuradas conservando la carpeta raíz.
  - `glob_directories`: elimina subcarpetas que coincidan con una expresión regular (por ejemplo, carpetas temporales UUID en `~/.vscode/extensions`).
  - `mixed`: combina limpieza de directorios con comandos CLI (por ejemplo, `pnpm store prune`).
- **Guardián de procesos Win32** (`CreateToolhelp32Snapshot`): pospone la limpieza si la aplicación asociada (como `Code.exe`, `chrome.exe` o `Spotify.exe`) sigue abierta.
- **Protecciones de seguridad**:
  - Modo `dry_run: true` activo por defecto (simula sin borrar).
  - Validación de rutas: exige rutas absolutas con al menos 3 niveles de profundidad y bloquea raíces del sistema (`%USERPROFILE%`, `%APPDATA%`, `%LOCALAPPDATA%`, `%WINDIR%`, etc.) y discos virtuales de Docker (`docker\wsl`, `docker_data.vhdx`).
  - Omite symlinks y *junctions* (`FILE_ATTRIBUTE_REPARSE_POINT`).
- **Estado persistente**: guarda la última ejecución por objetivo de forma atómica en `%LOCALAPPDATA%\cache-sentinel\state.json`.

## Uso

```powershell
# Compilar en modo release
cargo build --release

# Ejecutar simulación única (sin borrar archivos)
cargo run -- --once --dry-run

# Ejecutar limpieza real una vez
cargo run -- --once --live

# Forzar ejecución ignorando el intervalo semanal
cargo run -- --once --force --dry-run
```

### Opciones CLI

- `--once`: ejecuta un único ciclo y termina.
- `--force`: ignora `interval_days` y procesa todos los objetivos habilitados.
- `--dry-run` / `--live`: sobreescribe el valor `dry_run` de `cleanup_targets.json`.
- `--config <ruta>`: ruta alternativa al archivo de configuración.
- `--state <ruta>`: ruta alternativa al archivo de estado.

## Tests

```powershell
cargo test
```

## TODO

- [ ] Incluir una herramienta que detecte automáticamente carpetas con caché en la computadora del usuario.

