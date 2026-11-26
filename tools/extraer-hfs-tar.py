#!/usr/bin/env python3
"""Extrae el tar de hfstar en un directorio vacío.

Con --preparar-recovery, inicializa el volumen Data para la shell sin launchd.
El filtro de extracción rechaza los enlaces que resuelven fuera del destino.
"""
import argparse
import os
from pathlib import Path, PurePosixPath
import shutil
import tarfile
import tempfile


def preparar_recovery(raiz):
    """Inicializa un Data vacío sin modificar los enlaces de la imagen."""
    plantilla = raiz / 'System/Library/Templates/Data'
    datos = raiz / 'System/Volumes/Data'
    # No reemplazar un Data en uso ni escribir a través de enlaces fuera del volumen.
    if (not (raiz / 'usr/lib/dyld').is_file()
            or plantilla.resolve() != plantilla
            or not (plantilla / 'private/tmp').is_dir()
            or not (plantilla / 'private/etc/hosts').is_file()
            or datos.resolve() != datos or not datos.is_dir() or any(datos.iterdir())):
        raise SystemExit('No se preparó Data: se necesita una Recovery con plantilla y Data vacío')
    # Los enlaces pueden estar rotos antes de copiar Data. Comprobar adónde
    # apuntan, no si ya se pueden abrir: la copia debe bastar para activarlos.
    if ((raiz / 'tmp').resolve() != datos / 'private/tmp'
            or (raiz / 'etc/hosts').resolve() != datos / 'private/etc/hosts'):
        raise SystemExit('No se preparó Data: los enlaces de /tmp o /etc no apuntan al volumen Data')
    # Copiar y validar aparte: si falla la copia, el Data original queda intacto.
    with tempfile.TemporaryDirectory(prefix='.preparar-data-', dir=datos.parent) as temporal:
        copia = Path(temporal) / 'Data'
        # Preservar los enlaces de la plantilla en lugar de copiar sus destinos.
        shutil.copytree(plantilla, copia, symlinks=True)
        tmp = copia / 'private/tmp'
        hosts = copia / 'private/etc/hosts'
        if (tmp.resolve() != tmp or hosts.resolve() != hosts
                or not tmp.is_dir() or not hosts.is_file()):
            raise SystemExit('No se preparó Data: la plantilla no contiene /tmp y /etc/hosts utilizables')
        # La copia temporal está en el mismo sistema de archivos que Data.
        # El renombrado publica la copia completa sin mezclar árboles.
        copia.replace(datos)
    print('Volumen Data preparado para la shell sin launchd:', datos)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('archivo', type=Path)
    p.add_argument('destino', type=Path)
    p.add_argument('--preparar-recovery', action='store_true',
                   help='Inicializa Data desde la plantilla para usar la shell sin launchd')
    a = p.parse_args()
    destino = a.destino.resolve()
    if not destino.is_dir() or any(destino.iterdir()):
        raise SystemExit('El destino debe existir y estar vacío')

    def filtro(m, path):
        # hfstar puede escribir rutas de la raíz de macOS con un / inicial.
        # Normalizar ese prefijo no sustituye la comprobación del destino.
        m.name = m.name.lstrip('/')
        if m.islnk():
            # tar interpreta los enlaces duros desde la raíz de extracción.
            m.linkname = m.linkname.lstrip('/')
        elif m.issym() and m.linkname.startswith('/'):
            # Un enlace simbólico se resuelve desde su directorio padre.
            # Convertirlo a relativo conserva su destino dentro del invitado.
            target = destino / m.linkname.lstrip('/')
            parent = destino / str(PurePosixPath(m.name).parent)
            m.linkname = os.path.relpath(target, parent)
        # Los nodos de dispositivo y FIFO no forman parte de la copia de trabajo.
        if m.ischr() or m.isblk() or m.isfifo():
            return None
        # Verificar que las rutas y enlaces no salgan del destino. Python también
        # normaliza permisos y omite los propietarios registrados en el tar.
        return tarfile.data_filter(m, path)

    with tarfile.open(a.archivo) as t:
        t.extractall(destino, filter=filtro)
    print('Extracción terminada:', destino)
    if a.preparar_recovery:
        preparar_recovery(destino)


if __name__ == '__main__':
    main()
