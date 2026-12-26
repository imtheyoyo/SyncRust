//! XML des toasts : pur, échappé, sans action.

mod commun;

use commun::Donnees;
use syncrust_notif::toast::{xml_simple, xml_toast};

#[test]
fn xml_echappe_et_sans_action() {
    let mut d = Donnees::nouvelles("<b>\"Photos\" & co</b>");
    d.code = 2;
    d.rapport.erreurs = vec!["x".into()];
    let x = xml_toast(&d.fin());
    assert!(x.contains("template=\"ToastGeneric\""), "{x}");
    assert!(
        x.contains("<text>SyncRust : &lt;b&gt;&quot;Photos&quot; &amp; co&lt;/b&gt;</text>"),
        "{x}"
    );
    assert!(x.contains("<text>Échec (code 2)</text>"), "{x}");
    assert!(x.contains("1 erreur(s)"), "{x}");
    assert!(
        !x.contains("<actions") && !x.contains("activationType"),
        "{x}"
    );
    assert!(!x.contains("Simulation"));
    d.simulation = true;
    assert!(xml_toast(&d.fin()).contains("placement=\"attribution\">Simulation</text>"));
    // Bien formé : autant de balises ouvrantes que fermantes.
    assert_eq!(x.matches("<text").count(), x.matches("</text>").count());
}

#[test]
fn xml_simple_echappe() {
    assert_eq!(
        xml_simple("SyncRust : A & <B>", &["Début (raccourci=Ctrl+Alt+S)"]),
        "<toast><visual><binding template=\"ToastGeneric\"><text>SyncRust : A &amp; &lt;B&gt;</text>\
         <text>Début (raccourci=Ctrl+Alt+S)</text></binding></visual></toast>"
    );
}

#[cfg(not(windows))]
#[test]
fn hors_windows_non_inscrit() {
    let (ok, m) = syncrust_notif::toast::afficher("SyncRust.Portable", "<toast/>");
    assert!(!ok);
    assert_eq!(m, syncrust_notif::toast::NON_INSCRIT);
}
