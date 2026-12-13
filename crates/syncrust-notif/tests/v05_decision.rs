//! Décision de notifier : table `quand` × code × simulation × déclencheur.

use syncrust_core::profil_v05::Quand;
use syncrust_core::{Declenchement, Notifications};
use syncrust_notif::decision::{doit_notifier, est_manuel};

#[test]
fn table_quand_code() {
    let n = Notifications::default();
    let d = Declenchement::Planificateur;
    for (quand, attendus) in [
        (Quand::Toujours, [true, true, true, true]),
        (Quand::Avertissement, [false, true, true, true]),
        (Quand::Echec, [false, false, true, true]),
    ] {
        for code in 0..4 {
            assert_eq!(
                doit_notifier(&n, Some(quand), code, false, &d),
                attendus[code as usize],
                "{quand:?} code {code}"
            );
        }
    }
    // Sans surcharge du canal : `notifications.quand`.
    let n2 = Notifications {
        quand: Quand::Echec,
        ..Notifications::default()
    };
    assert!(!doit_notifier(&n2, None, 1, false, &d));
    assert!(doit_notifier(&n2, None, 2, false, &d));
    // La surcharge du canal l'emporte.
    assert!(doit_notifier(&n2, Some(Quand::Toujours), 0, false, &d));
}

#[test]
fn simulation_et_manuel() {
    let d = Declenchement::Periodique;
    let n = Notifications::default();
    assert!(n.pas_en_simulation, "défaut : pas en simulation");
    assert!(!doit_notifier(&n, None, 0, true, &d));
    let n_sim = Notifications {
        pas_en_simulation: false,
        ..Notifications::default()
    };
    assert!(doit_notifier(&n_sim, None, 0, true, &d));

    let n_pm = Notifications {
        pas_manuel: true,
        ..Notifications::default()
    };
    for (decl, manuel) in [
        (Declenchement::Manuel, true),
        (Declenchement::Mcp, true),
        (Declenchement::Planificateur, false),
        (Declenchement::Periodique, false),
        (Declenchement::OuvertureSession, false),
        (
            Declenchement::Fichiers {
                cote: "gauche".into(),
            },
            false,
        ),
    ] {
        assert_eq!(est_manuel(&decl), manuel, "{decl:?}");
        assert_eq!(
            doit_notifier(&n_pm, None, 2, false, &decl),
            !manuel,
            "{decl:?}"
        );
        // Sans `pas_manuel`, une exécution manuelle notifie.
        assert!(doit_notifier(&n, None, 2, false, &decl));
    }
}
