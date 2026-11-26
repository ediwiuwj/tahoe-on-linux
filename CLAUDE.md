# Trabajo en Tahoe on Linux

## Migración e integración

- Migrar a Rust el código activo, excepto los archivos Python existentes: se mantienen en Python.
- Trabajar en `work/migracion-rust`, que parte de `work/integrate-metal2vulkan`. Conservar la edición y los commits en la copia local.
- Revisar y validar cada subsistema antes de pasar al siguiente. Dejar los cambios en la rama de trabajo para revisión antes de integrar en `main`. Integrar únicamente los cambios útiles, estabilizados y validados; no fusionar en bloque ramas o parches experimentales.

## Compilación y pruebas del emulador

- Usar un runtime CPU de Google Colab con RAM ampliada (`colab new --high-mem`) mediante Colab CLI. Primero comprobar que la CLI esté configurada y verificar la arquitectura `x86_64` y la memoria asignada.
- Transferir la revisión exacta del código, incluidos los cambios locales pendientes y archivos nuevos de la migración. Registrar el commit base y los cambios probados. No incluir credenciales, archivos de configuración privados ni binarios de Apple provenientes del equipo.
- Si falta Recovery en Colab, intentar obtenerla directamente de Apple con `macrecovery.py` de Dortania/OpenCorePkg. Verificar versión y arquitectura antes de probar; no asumir que la imagen de Recovery contiene el instalador completo.
- Compilar `tahoe-run` completo y ejecutar las pruebas de `tahoe-run/nucleo`. Si el runtime ya tiene las dependencias y archivos de Recovery necesarios, probar el arranque y comprobar que `sw_vers` e `id` respondan.
- Si algo falla, conservar la salida completa, investigar el error y continuar con las comprobaciones independientes que sí se puedan realizar.
- Informar en español sencillo qué cambió, qué compiló, qué pruebas pasaron y qué queda por comprobar en el equipo local. Distinguir pruebas de Colab y pruebas locales.
