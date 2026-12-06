# Trabajo en Tahoe on Linux

Ver también [`AGENTS.md`](AGENTS.md) para la guía general del repositorio (arquitectura 100 % Rust, convenciones de herramientas y CI).

## Flujo local y validación en Colab

- El emulador `tahoe-run/nucleo/` es 100 % Rust; las herramientas existentes en Python se mantienen en Python y todas las herramientas de `tools/` deben admitir `-h` / `--help`.
- Trabajar en `work` y validar cada subsistema antes de integrar en `main`; conservar cambios útiles, estabilizados y validados (sin fusionar ramas experimentales en bloque).
- Para compilar y validar `tahoe-run` con macOS 26 completo o Recovery, usar un runtime CPU `x86_64` de Google Colab con RAM ampliada (`colab new --high-mem`) sobre almacenamiento nativo (`/content`, sin `fuse2fs`), comprobando arquitectura y memoria antes de empezar.
- Transferir la revisión exacta (sin credenciales, claves OSK ni binarios de Apple), compilar con `tahoe-run/build.sh`, correr `cargo test --lib`, validar con `tools/diag/bateria.sh` y `tools/diag/shm_fugas.py --verificar-limpio`, guardar el log en `tools/colab/logs/` y detener la sesión de Colab al terminar.
- Informar en español sencillo qué cambió, qué compiló, qué pruebas pasaron y qué queda pendiente, distinguiendo pruebas en Colab y comprobaciones locales.
