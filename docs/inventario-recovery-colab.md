# Inventario de la shell de Recovery en Colab

- Recovery oficial x86_64: macOS 26.6.2 (25G83), descargada y verificada con `macrecovery.py`.
- Colab CPU con RAM ampliada (51 GiB). Emulador compilado desde `f83ce2d` más los cambios locales que migran `darwin_errno` y `darwin_open_flags` a Rust. SHA-256 del binario: `4408fba5da1167e1ee910e5f88dc7468580d9345934829c691d97a163e473e0c`.
- `tools/shell_survey.sh` no pudo completar el arranque con `launchd`: Colab denegó `--mount-proc`. Sin esa opción, y conservando el espacio de nombres PID, `launchd` arrancó pero terminó tras `mount_tmpfs: Unsuccessful mount: Operation not permitted` al preparar `/System/Volumes/Data`.
- Segunda medición: mismas 79 órdenes, ejecutadas individualmente sin `launchd`, con un límite de seis segundos. El resultado no sustituye el inventario con servicios. La prueba se hizo sobre la imagen extraída, sin preparar Data desde la plantilla de Apple.

## Resultados

**39 OK, 36 con error, 4 omitidas, 0 plazos agotados.** `OK` solo significa código de salida cero.

- **16 no encontradas:** `top`, `du`, `file`, `vm_stat`, `memory_pressure`, `system_profiler`, `networksetup`, `dscacheutil`, `gzip`, `zip`, `python3`, `ruby`, `open`, `osascript`, `say` y `startosinstall`. También se comprobó que `softwareupdate` no está en el `PATH` estándar de la imagen, aunque no se ejecutó.
- **Dependencia faltante:** `uptime` sí existe, pero `dyld` no pudo cargar `/usr/lib/libsbuf.dylib`. No se ha determinado si la biblioteca tampoco existe en una Recovery nativa equivalente.
- **Pruebas con opciones no admitidas:** `sed --version` y `xargs --version`. Hay que probar operaciones reales con su sintaxis BSD.
- **Servicios o estado de usuario:** fallaron `launchctl list`, `launchctl print system`, las dos órdenes `diskutil`, `log show`, `dscl`, `security list-keychains`, `caffeinate` y `ssh -V`. `defaults read -g` indicó que el dominio global no existía. Estos resultados no se deben atribuir a un fallo del emulador sin repetirlos con los servicios y el volumen Data disponibles.
- **Rutas y volúmenes:** fallaron `tar`, `sort`, `touch`/`rm`, `mkdir`/`rm`, `ln`/`rm` y `xattr` al usar `/tmp` o `/etc/hosts`. `bless --info` indicó que no había volumen Preboot para ese contenedor.
- **Omitidas:** `chmod` y `chown` sobre `/etc/hosts`, `shutdown` y `softwareupdate -l`. No se ejecutaron acciones administrativas en el inventario sin servicios.

## Verificación con Data preparado

Se confirmó que Data estaba vacío y que `/private`, `/etc`, `/tmp` y `/var` apuntaban a rutas que aún no existían. Tras copiar la plantilla original `System/Library/Templates/Data` en el Data de la extracción de Colab, esas rutas quedaron disponibles. Con el mismo binario y sin `launchd`:

- Pasaron `tar` (crear y listar), `sort`, `touch`/`rm`, `mkdir`/`rm`, `ln -s`, `xattr` (escribir y leer), `chmod` (verificar permisos) y `chown` (verificar UID). No se modificó `/etc/hosts`.
- Pasaron `sed` y `xargs` con operaciones reales y sintaxis BSD, y `ssh -V` ahora encontró al usuario.
- Se buscaron las 16 herramientas no encontradas, más `softwareupdate`, en los directorios estándar de binarios y de aplicaciones de la imagen: ninguna apareció.
- `uptime` siguió fallando (134): no se encontró `libsbuf.dylib` suelta ni su ruta en la caché `dyld` x86_64 descargada. Esto describe la imagen probada, no todas las instalaciones de Recovery.
- `bless --info` siguió informando que el contenedor no tiene Preboot (código 5).

## Validación del extractor automático

En el runtime de Colab con RAM ampliada, `tools/extraer-hfs-tar.py --preparar-recovery` procesó el tar oficial de Recovery 26.6.2 en un directorio nuevo. Terminó correctamente y se comprobó desde Linux que `tmp` era un directorio y `etc/hosts` un archivo. El primer intento de comprobar Bash sobre esa nueva extracción perdió la conexión con Colab CLI. El reintento terminó correctamente: la shell sin `launchd` ejecutó `sw_vers` e `id` y comprobó la escritura, lectura y eliminación de un archivo temporal en `/tmp`.

## Pendiente

Repetir el inventario con `launchd` en un entorno que permita montar el tmpfs de Recovery antes de clasificar los fallos de servicios. Medir la cobertura contra las herramientas de Recovery, no contra las de macOS completo.
