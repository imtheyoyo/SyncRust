#!/usr/bin/env python3
"""Génère docs/recette/RECETTE_vX.Y.Z.html depuis tests_vX.Y.Z.json et modele_recette.html.

Usage : python3 generer_recette.py 0.2.0
Le JSON contient {"intro": "...", "tests": [{"id","s","t","steps","att"}]}.
"""
import json
import sys
from pathlib import Path

ici = Path(__file__).parent
version = sys.argv[1]
donnees = json.loads((ici / f"tests_v{version}.json").read_text(encoding="utf-8"))
modele = (ici / "modele_recette.html").read_text(encoding="utf-8")
page = (
    modele.replace("__VERSION__", version)
    .replace("__INTRO__", donnees["intro"])
    .replace("__TESTS__", json.dumps(donnees["tests"], ensure_ascii=False))
)
(ici / f"RECETTE_v{version}.html").write_text(page, encoding="utf-8")
print(f"RECETTE_v{version}.html : {len(donnees['tests'])} tests")
