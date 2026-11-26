# Guía de Recovery: de la imagen oficial a la shell

Esta guía explica qué hace cada herramienta, qué comprueba cada prueba y cómo localizar un fallo. Para los comandos de arranque, consulta [Probarlo en el README](../README.md#probarlo).

## Qué se ejecuta y dónde

| Componente | Dónde corre | Responsabilidad |
|---|---|---|
| `macrecovery.py` de OpenCorePkg | Linux | Descarga la Recovery de Apple y verifica la imagen con su `chunklist`. No prepara un instalador completo. |
| `tools/dmg2raw.py` y `hfstar` | Linux | Convierten el DMG a una imagen cruda y extraen la partición HFS+ a un tar. |
| `tools/extraer-hfs-tar.py` | Linux | Extrae el tar en un directorio vacío. Con `--preparar-recovery`, inicializa Data desde la plantilla de Apple. |
| `tahoe-run` | Linux | Carga Mach-O y `dyld` y traduce las llamadas del invitado a Linux. No arranca el kernel XNU. |
| Bash, `launchd` y las herramientas de Recovery | Invitado | Son ejecutables originales de Apple. El repositorio no los incluye. |

## Preparación de la imagen

1. Descarga y verifica `BaseSystem.dmg` con `macrecovery.py`. Conserva el DMG y su `chunklist` fuera del repositorio.
2. Convierte el DMG con `python3 -I tools/dmg2raw.py /ruta/BaseSystem.dmg /ruta/imagen.raw`. Inspecciona la tabla de particiones de esa imagen y extrae la partición Apple HFS+ a un archivo separado. No reutilices desplazamientos de otra versión: pueden variar entre imágenes.
3. Usa `hfstar --force /ruta/particion-hfs.raw /ruta/Recovery.tar`. La revisión de `hfsfuse` que usa CI y sus dependencias están en [el flujo de herramientas HFS](../.github/workflows/hfs-tools.yml).
4. Crea un directorio vacío y ejecuta `python3 -I tools/extraer-hfs-tar.py --preparar-recovery /ruta/Recovery.tar /ruta/Recovery-extraida`. Si solo quieres inspeccionar el contenido sin inicializar Data, omite `--preparar-recovery`.
5. Define `TAHOE_ROOT` con la ruta a ese directorio. Debe contener `bin/bash`, `usr/lib/dyld` y `System/Library/dyld/dyld_shared_cache_x86_64`. Si preparaste Data, también deben estar disponibles `tmp` y `etc/hosts`. Puedes usar `TAHOE_RUN` para seleccionar el ejecutable del emulador si lo compilaste fuera del árbol.

### Por qué hay que preparar Data

La imagen extraída contiene los enlaces, pero su volumen Data puede estar vacío. En la imagen probada, `/private` apunta a `System/Volumes/Data/private`, y `/tmp` y `/etc` pasan por `/private`. El extractor copia la plantilla a un directorio temporal, valida las rutas necesarias y luego reemplaza el directorio Data vacío. No mezcla la plantilla con datos existentes. Si Data no está vacío y quieres reproducir la preparación, usa una extracción nueva.

Esto basta para hacer pruebas de la shell **sin `launchd`**. Al arrancar con `--launchd`, Recovery intenta montar su propio `tmpfs` para Data. Es una operación distinta: preparar Data de antemano no da al anfitrión permiso para montar `tmpfs`.

## Primer arranque y comprobaciones

Si cerraste la terminal después de extraer la imagen, vuelve a definir las rutas desde la raíz del repositorio. `TAHOE_ROOT` apunta al **directorio extraído**, no al DMG ni al tar. Solo necesitas `TAHOE_RUN` si el binario no está en su ubicación predeterminada (`tahoe-run/tahoe-run`).

```sh
export TAHOE_ROOT='/ruta/a/Recovery-extraida'
# export TAHOE_RUN='/ruta/al/binario/tahoe-run'

test -f "$TAHOE_ROOT/bin/bash" &&
    test -f "$TAHOE_ROOT/usr/lib/dyld" &&
    test -f "$TAHOE_ROOT/System/Library/dyld/dyld_shared_cache_x86_64" &&
    tools/macos-shell.sh -c 'sw_vers && id'
```

`sw_vers` muestra la versión y compilación de la **Recovery invitada**. Si `id` muestra `uid=0`, es la identidad que ve el invitado; no significa que la terminal de Linux haya adquirido privilegios. Para abrir Bash interactivo, ejecuta `tools/macos-shell.sh` y escribe `exit` para salir.

Después de preparar Data, puedes probar una operación de archivos sin tocar `/etc/hosts` ni depender de servicios:

```sh
tools/macos-shell.sh -c '
    f=$(mktemp /tmp/tahoe-prueba.XXXXXXXX) || exit 1
    trap '\''rm -f -- "$f"'\'' EXIT
    printf "%s\n" Tahoe > "$f" && grep -qx Tahoe "$f"
'
```

Si las pruebas básicas pasan, `tools/macos-shell.sh --launchd -c 'launchctl list'` comprueba el acceso a los servicios. Para probar solo dos órdenes del inventario, usa `tools/shell_survey.sh 'sw_vers' 'id'`. Ejecuta el inventario completo solo sobre una copia de pruebas: algunas órdenes escriben preferencias, cambian permisos o intentan programar un apagado del invitado. Consulta las opciones con `-h` o `--help` antes de iniciar cada herramienta.

## Cómo validar y clasificar fallos

| Prueba | Qué comprueba | Qué no demuestra |
|---|---|---|
| `tools/macos-shell.sh -c 'sw_vers; id'` | Que arranca Bash y se pueden ejecutar programas del invitado. | Que arrancaron los servicios de Recovery. |
| `tools/probar-shell.py --help` | Indica cómo ejecutar la suite de procesos, redirecciones, archivos y señales. | La suite no es el inventario de comandos. |
| `tools/shell_survey.sh --help` | Indica cómo ejecutar el inventario de 79 órdenes o un subconjunto con `launchd`. | Un código 0 no comprueba por sí solo el resultado de la operación; por ejemplo, `curl -V` solo verifica que arranca. |

- **`command not found`**: comprueba si el ejecutable existe en la imagen o si falta en `PATH`. Recovery no trae todas las herramientas del sistema completo.
- **No existe `/tmp` o `/etc/hosts`**: comprueba Data y sus enlaces antes de atribuir el fallo a `tar`, `touch`, `sort` u otra herramienta de archivos.
- **`Permission denied` al montar o `Operation not permitted` en `mount_tmpfs`**: comprueba qué permite el anfitrión. En el runtime de Colab probado impidió completar el arranque con `launchd`; no se puede clasificar el fallo de un servicio con ese resultado.
- **Opción no admitida**: comprueba la sintaxis de macOS. Por ejemplo, `sed --version` falla, pero `printf abc | sed 's/a/A/'` verifica una operación real.
- **`Library not loaded`**: guarda el mensaje completo de `dyld`, comprueba el archivo y la caché correspondiente a la arquitectura. No copies bibliotecas de otra versión para dar el caso por aprobado.

Para que otra persona pueda repetir una medición, anota el commit y los cambios locales, la versión y compilación de Recovery, el entorno anfitrión, si Data estaba preparado, si se usó `launchd` y el comando exacto con su salida. Consulta los [resultados de Colab](inventario-recovery-colab.md) y las [regresiones de shell](regresiones-shell.md) como ejemplos.
