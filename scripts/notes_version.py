#!/usr/bin/env python3
"""Extrait de CHANGELOG.md la section d'une version (« 0.4.0 » ou « v0.4.0 »).

Usage : python3 scripts/notes_version.py 0.4.0 [notes.md]
(sans fichier : sortie standard ; le fichier est écrit en UTF-8, ce qui évite
les problèmes d'encodage de la console Windows).
Code 1 si la section est absente (la release ne doit pas partir sans notes).
"""
import re
import sys
from pathlib import Path

version = sys.argv[1].lstrip("v")
texte = Path(__file__).resolve().parent.parent.joinpath("CHANGELOG.md").read_text(encoding="utf-8")
sections = re.split(r"^## ", texte, flags=re.M)[1:]
for section in sections:
    titre, _, corps = section.partition("\n")
    if titre.split()[0] == version:
        notes = f"Version {titre.strip()}\n\n{corps.strip()}\n"
        if len(sys.argv) > 2:
            Path(sys.argv[2]).write_text(notes, encoding="utf-8")
        else:
            sys.stdout.reconfigure(encoding="utf-8")
            sys.stdout.write(notes)
        sys.exit(0)
print(f"section {version} absente de CHANGELOG.md", file=sys.stderr)
sys.exit(1)
