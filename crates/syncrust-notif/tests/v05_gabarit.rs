//! Gabarits : variables d'exécution, échappements URL, HTML et JSON, aucune
//! variable d'environnement.

mod commun;

use commun::Donnees;
use syncrust_notif::gabarit::{contexte, developper_gabarit, Echappement};

#[test]
fn variables_d_execution() {
    let mut d = Donnees::nouvelles("Photos");
    d.code = 1;
    d.rapport.avertissements = vec!["a".into(), "b".into()];
    d.jsonl = Some(std::path::PathBuf::from(
        "dossier/journaux/Photos_20261214-213000.jsonl",
    ));
    let ctx = contexte(&d.fin());
    let t = developper_gabarit(
        "%PROFILENAME%|%RUNRESULT%|%PROFILEFAILED%|%CODE%|%MODE%|%DECLENCHEUR%|%SIMULATION%|\
         %DEBUT%|%FIN%|%DUREE%|%COPIES%|%SUPPRESSIONS%|%OCTETS%|%ERREURS%|%AVERTISSEMENTS%|\
         %CONFLITS%|%JOURNAL%|%ABANDON%|%YEAR%",
        &ctx,
        Echappement::Aucun,
    );
    assert_eq!(
        t,
        "Photos|Avertissements|0|1|miroir|planificateur|non|2026-12-14 21:30:00|\
         2026-12-14 21:31:05|00:01:05|3|1|1234|0|2|0|Photos_20261214-213000.jsonl||2026"
    );
}

#[test]
fn echappements_selon_la_cible() {
    let mut d = Donnees::nouvelles("a \"b\" & <c> é");
    d.code = 2;
    let ctx = contexte(&d.fin());
    assert_eq!(
        developper_gabarit(
            "https://h/x?p=%PROFILENAME%&r=%RUNRESULT%",
            &ctx,
            Echappement::Url
        ),
        "https://h/x?p=a%20%22b%22%20%26%20%3Cc%3E%20%C3%A9&r=%C3%89chec"
    );
    assert_eq!(
        developper_gabarit("<b>%PROFILENAME%</b>", &ctx, Echappement::Html),
        "<b>a &quot;b&quot; &amp; &lt;c&gt; é</b>"
    );
    let json = developper_gabarit(
        r#"{"profil":"%PROFILENAME%","code":%CODE%}"#,
        &ctx,
        Echappement::Json,
    );
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["profil"], "a \"b\" & <c> é");
    assert_eq!(v["code"], 2);
}

#[test]
fn environnement_jamais_developpe() {
    let mut d = Donnees::nouvelles("p");
    // Variable du profil qui cite l'environnement : non développée non plus.
    d.profil.variables.insert("CHEMIN".into(), "%PATH%".into());
    let ctx = contexte(&d.fin());
    for e in [
        Echappement::Aucun,
        Echappement::Url,
        Echappement::Html,
        Echappement::Json,
    ] {
        assert_eq!(developper_gabarit("x%PATH%y", &ctx, e), "x%PATH%y");
        assert_eq!(developper_gabarit("%THISPATH%", &ctx, e), "%THISPATH%");
        assert!(!developper_gabarit("%CHEMIN%", &ctx, e)
            .contains(&std::env::var("PATH").unwrap_or_else(|_| "/usr".into())));
    }
    // `%%`, inconnues et pourcentages littéraux.
    assert_eq!(
        developper_gabarit("50% de 100% %INCONNUE% %%", &ctx, Echappement::Aucun),
        "50% de 100% %INCONNUE% %%"
    );
}
