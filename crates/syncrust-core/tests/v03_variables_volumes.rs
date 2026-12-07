//! Lot C : variables de volume (`%LABEL=…%`, `%SERIAL=…%`, `%DISKLABEL%`,
//! `%IGNORE_ERR%`…) développées d'après des listes de volumes factices, plus un
//! contrôle réel sous Windows (le volume `C:`).

use syncrust_core::variables::{
    developper, developper_profil_verifie_avec_volumes, developper_verifie_avec_volumes, Contexte,
};
use syncrust_core::volumes::InfoVolume;
use syncrust_core::{Erreur, Mode, Profil};

fn vol(guid: &str, points: &[&str], etiquette: &str, serie: u32) -> InfoVolume {
    InfoVolume {
        chemin_guid: format!("\\\\?\\Volume{{{guid}}}\\"),
        points_montage: points.iter().map(|s| s.to_string()).collect(),
        etiquette: etiquette.to_string(),
        serie,
    }
}

fn volumes() -> Vec<InfoVolume> {
    vec![
        vol("aaaa", &["C:\\"], "Systeme", 0x1111_2222),
        vol("bbbb", &["E:\\"], "SAUVEGARDE", 0x1234_ABCD),
        vol("cccc", &["F:\\"], "Mon Disque", 0x0000_00FF),
    ]
}

fn ctx() -> Contexte {
    Contexte::depuis_profil(&Profil::nouveau("Mon profil", "g", "d", Mode::Sauvegarde))
}

fn dev(texte: &str) -> Result<String, Erreur> {
    developper_verifie_avec_volumes(texte, &ctx(), &volumes())
}

fn dev_ok(texte: &str) -> String {
    dev(texte).unwrap_or_else(|e| panic!("{texte} : {e}"))
}

fn dev_err(texte: &str) -> String {
    match dev(texte) {
        Err(Erreur::Volume(m)) => m,
        autre => panic!("{texte} : erreur de volume attendue, obtenu {autre:?}"),
    }
}

#[test]
fn etiquette_et_serie_donnent_la_lettre() {
    assert_eq!(dev_ok("%LABEL=SAUVEGARDE%Archives"), "E:\\Archives");
    assert_eq!(dev_ok("%label=sauvegarde%Archives"), "E:\\Archives");
    assert_eq!(dev_ok("%SERIAL=1234-ABCD%Archives\\x"), "E:\\Archives\\x");
    assert_eq!(dev_ok("%SERIAL=1234abcd%"), "E:\\");
    assert_eq!(
        dev_ok("%LABELVOL=SAUVEGARDE%Archives"),
        "\\\\?\\Volume{bbbb}\\Archives"
    );
    assert_eq!(dev_ok("%SERIALVOL=1234-ABCD%"), "\\\\?\\Volume{bbbb}\\");
}

#[test]
fn espaces_permis_seulement_apres_les_prefixes() {
    assert_eq!(dev_ok("%LABEL=Mon Disque%Documents"), "F:\\Documents");
    assert_eq!(dev_ok("50% de 100%"), "50% de 100%");
    assert_eq!(
        dev_ok("100% LABEL=SAUVEGARDE% x"),
        "100% LABEL=SAUVEGARDE% x"
    );
    assert_eq!(dev_ok("a % b % c"), "a % b % c");
}

#[test]
fn separateur_final_non_double() {
    assert_eq!(dev_ok("%LABEL=SAUVEGARDE%\\Archives"), "E:\\Archives");
    assert_eq!(dev_ok("%LABEL=SAUVEGARDE%/Archives"), "E:\\Archives");
    assert_eq!(dev_ok("%LABEL=SAUVEGARDE%"), "E:\\");
}

#[test]
fn une_seule_valeur_de_recherche_par_chaine() {
    // Réutilisable plusieurs fois, y compris sous un autre préfixe.
    assert_eq!(
        dev_ok("%LABEL=SAUVEGARDE%a;%LABELVOL=sauvegarde%b"),
        "E:\\a;\\\\?\\Volume{bbbb}\\b"
    );
    let m = dev_err("%LABEL=SAUVEGARDE%a;%LABEL=Systeme%b");
    assert!(m.contains("une seule valeur de recherche"), "{m}");
    let m = dev_err("%LABEL=SAUVEGARDE%a;%SERIAL=1234-ABCD%b");
    assert!(m.contains("une seule valeur de recherche"), "{m}");
    // Les lectures inverses ne comptent pas comme valeur de recherche.
    assert_eq!(dev_ok("%LABEL=SAUVEGARDE%%LABELOF=F:%"), "E:\\Mon Disque");
    // Chaque chaîne a sa propre valeur : le profil peut viser deux volumes.
    let mut p = Profil::nouveau(
        "t",
        "%LABEL=SAUVEGARDE%g",
        "%LABEL=Mon Disque%d",
        Mode::Miroir,
    );
    p.exclusions = vec!["%SERIAL=1234-ABCD%x".into()];
    let c = Contexte::depuis_profil(&p);
    let dev = developper_profil_verifie_avec_volumes(&p, &c, &volumes()).unwrap();
    assert_eq!(dev.gauche.to_string_lossy(), "E:\\g");
    assert_eq!(dev.droite.to_string_lossy(), "F:\\d");
    assert_eq!(dev.exclusions, vec!["E:\\x"]);
}

#[test]
fn volume_introuvable_refuse() {
    let m = dev_err("%LABEL=INCONNU%Archives");
    assert!(m.contains("aucun volume"), "{m}");
    // IGNORE_ERR ne tolère que les doublons, pas l'absence.
    let m = dev_err("%LABEL=INCONNU%%IGNORE_ERR%x");
    assert!(m.contains("aucun volume"), "{m}");
}

#[test]
fn doublon_refuse_sauf_ignore_err() {
    let mut l = volumes();
    l.push(vol("dddd", &["G:\\"], "sauvegarde", 0x0000_0002));
    let essai = |t: &str| developper_verifie_avec_volumes(t, &ctx(), &l);
    match essai("%LABEL=SAUVEGARDE%Archives") {
        Err(Erreur::Volume(m)) => {
            assert!(m.contains("2 volumes") && m.contains("IGNORE_ERR"), "{m}");
        }
        autre => panic!("{autre:?}"),
    }
    // IGNORE_ERR n'importe où dans la chaîne : choix déterministe (E: avant G:).
    assert_eq!(
        essai("%LABEL=SAUVEGARDE%Archives%IGNORE_ERR%").unwrap(),
        "E:\\Archives"
    );
    assert_eq!(
        essai("%IGNORE_ERR%%LABEL=SAUVEGARDE%Archives").unwrap(),
        "E:\\Archives"
    );
    // Un autre volume reste visable sans ambiguïté.
    assert_eq!(essai("%SERIAL=0000-0002%x").unwrap(), "G:\\x");
}

#[test]
fn volume_du_lecteur_en_tete_de_chaine() {
    assert_eq!(
        dev_ok("%LABEL=SAUVEGARDE%Rotation\\%DISKLABEL%"),
        "E:\\Rotation\\SAUVEGARDE"
    );
    assert_eq!(
        dev_ok("E:\\Rotation\\%DISKSERIAL%\\%YEAR%")
            .replace(&ctx().maintenant.format("%Y").to_string(), "AAAA"),
        "E:\\Rotation\\1234-ABCD\\AAAA"
    );
    assert_eq!(dev_ok("F:\\%disklabel%"), "F:\\Mon Disque");
    // Pas de lecteur en tête, ou lecteur inconnu : refus.
    assert!(dev_err("relatif\\%DISKLABEL%").contains("commence par un lecteur"));
    assert!(dev_err("Z:\\%DISKSERIAL%").contains("commence par un lecteur"));
    assert!(dev_err("\\\\nas\\partage\\%DISKLABEL%").contains("commence par un lecteur"));
}

#[test]
fn variables_du_profil_et_volumes_combinees() {
    let mut p = Profil::nouveau("t", "%RACINE%Docs", "d", Mode::Sauvegarde);
    p.variables
        .insert("RACINE".into(), "%LABEL=SAUVEGARDE%".into());
    let c = Contexte::depuis_profil(&p);
    let dev = developper_profil_verifie_avec_volumes(&p, &c, &volumes()).unwrap();
    assert_eq!(dev.gauche.to_string_lossy(), "E:\\Docs");
    // Deux valeurs différentes obtenues par des variables imbriquées : refus.
    p.gauche = "%RACINE%%LABEL=Systeme%".into();
    let c = Contexte::depuis_profil(&p);
    assert!(matches!(
        developper_profil_verifie_avec_volumes(&p, &c, &volumes()),
        Err(Erreur::Volume(_))
    ));
}

#[test]
fn sans_environnement_les_volumes_ne_sont_pas_developpes() {
    // Comme l'environnement : le serveur MCP compare avec/sans pour refuser.
    let sans = ctx().sans_environnement();
    for t in [
        "%LABEL=SAUVEGARDE%Archives",
        "E:\\%DISKLABEL%",
        "%IGNORE_ERR%",
        "%LABEL=INCONNU%",
    ] {
        assert_eq!(
            developper_verifie_avec_volumes(t, &sans, &volumes()).unwrap(),
            t
        );
    }
}

#[test]
fn developper_tolerant_laisse_la_variable_en_cas_d_erreur() {
    // Hors Windows l'énumération réelle est vide : le volume est introuvable,
    // la variable reste telle quelle (aucun panic, aucun texte inventé).
    #[cfg(not(windows))]
    assert_eq!(
        developper("%LABEL=SAUVEGARDE%Archives", &ctx()),
        "%LABEL=SAUVEGARDE%Archives"
    );
    #[cfg(windows)]
    let _ = developper("%LABEL=SAUVEGARDE_INEXISTANT_XYZ%Archives", &ctx());
}

#[cfg(not(windows))]
#[test]
fn developper_verifie_refuse_un_volume_absent_du_systeme() {
    let r = syncrust_core::variables::developper_verifie("%LABEL=SAUVEGARDE%x", &ctx());
    assert!(matches!(r, Err(Erreur::Volume(_))), "{r:?}");
}

/// Contrôle réel (CI Windows) : l'étiquette et le numéro de série de `C:`
/// donnent `C:\`.
#[cfg(windows)]
#[test]
fn volume_c_reel() {
    use syncrust_core::variables::developper_verifie;
    let tous = syncrust_core::volumes::enumerer();
    let Some(c) = tous.iter().find(|v| {
        v.points_montage
            .iter()
            .any(|p| p.eq_ignore_ascii_case("C:\\"))
    }) else {
        panic!("volume C: introuvable parmi {} volumes", tous.len());
    };
    let serie = syncrust_core::volumes::formater_serie(c.serie);
    let doublons_serie = tous.iter().filter(|v| v.serie == c.serie).count();
    if doublons_serie == 1 {
        assert_eq!(
            developper_verifie(&format!("%SERIAL={serie}%Temp"), &ctx()).unwrap(),
            "C:\\Temp"
        );
        assert_eq!(
            developper_verifie("C:\\%DISKSERIAL%", &ctx()).unwrap(),
            format!("C:\\{serie}")
        );
    } else {
        eprintln!("ignoré : numéro de série de C: partagé par plusieurs volumes");
    }
    let doublons_etiquette = tous
        .iter()
        .filter(|v| v.etiquette.eq_ignore_ascii_case(&c.etiquette))
        .count();
    if !c.etiquette.is_empty() && doublons_etiquette == 1 {
        assert_eq!(
            developper_verifie(&format!("%LABEL={}%Temp", c.etiquette), &ctx()).unwrap(),
            "C:\\Temp"
        );
    } else {
        eprintln!("ignoré : étiquette de C: vide ou partagée");
    }
}
