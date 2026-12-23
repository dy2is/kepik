# Kepik — journal des décisions

Une ligne par décision, avec la preuve. Sert à ne pas re-débattre ce qui est tranché.

| Date | Décision | Preuve | Statut |
|---|---|---|---|
| 2026-12-22 | Borner les retries 524 (8/requête, 24/objectif) | test original affirmait 512 replays | livré `8081b5c` |
| 2026-12-22 | Plancher de backoff : le ramp ne redescend pas sous l'objectif | `begin_request` remettait à 0 | livré `8081b5c` |
| 2026-12-22 | Le steering ne remet plus le compteur de plan à zéro | `reset_advice` effaçait `plan_items` | livré `8081b5c` |
| 2026-12-23 | Le détecteur d'inactivité tourne sur tous les tours | `adaptive.then(...)` le limitait aux enfants | livré `737877f` |
| 2026-12-23 | Seuil d'inactivité 32 (pas 120) | 66 lots consécutifs sans preuve mesurés | livré `737877f` |
| 2026-12-23 | Invariants mémoire testés mécaniquement | 3 kinds sans producteur, 5 producteurs `<work-state>` | livré `500a4a4` |
| 2026-12-23 | **Extraction de contraintes par lexique : SUPPRIMÉE** | gardait 2/10 du vrai prompt ; ratait 3 règles majeures ; pouvait épingler un mot de passe | livré `2988706` |
| 2026-12-23 | **Plafond total d'étapes : SUPPRIMÉ** | 0 arrêt `steps` sur 165 sessions ; les 120 étaient une hallucination du modèle | livré `4d2d008` |
| 2026-12-23 | Le journal écrit le vrai nombre (32) | écrivait `DEFAULT_TURN_STEPS` (120) alors que la porte est à 32 | livré `4d2d008` |
| 2026-12-23 | Refus de continuation remonté | `let _` jetait l'erreur | livré `a7d9bdc` |
| 2026-12-23 | L'acteur répond `indeterminate`, pas `accepted` | test mesuré : `{"delivery":"indeterminate"}` | livré `636f8c1` |
| 2026-12-23 | Frontière de mot obligatoire avant `sk-`/`ghp_`/`xoxb-` | `task-force` devenait `ta[REDACTED]` | livré `dc24999` |
| 2026-12-23 | **Ne pas élargir le charset des jetons à `/`** | a réécrit un `output_path` fonctionnel en `[redacted-by-kepik]` dans le journal ; attrapé par un test existant | livré `dc24999` (forme base64 étroite à la place) |
| 2026-12-23 | Veto par nom de clé : `cookie`, `dsn`, `signature`, `webhook`, `access_key` | cookie de session émis verbatim | livré `dc24999` |
| 2026-12-23 | Rapport : **allowlist de champs**, jamais un scrub du texte brut | `redact_for_diagnostics` rate les mots de passe courts, les chaînes de connexion, les chemins et ne voit pas les **clés** | livré `783d99d` |
| 2026-12-23 | Rapport : **double garde** `contains_secret_pattern` **et** stabilité sous `redact_for_diagnostics` | les deux détecteurs se contredisent : `AKIA1234` n'est vu que par le premier, `[secret]…[/secret]` que par le second | livré `783d99d` |
| 2026-12-23 | Rapport : `darwin` testé **avant** `win` | `darwin` contient `win` : tout Mac était rapporté comme Windows | livré `783d99d` |
| 2026-12-23 | Rapport : **jamais d'envoi automatique** | un agent ne doit pas pouvoir persister une action irréversible | livré `783d99d` |
| 2026-12-23 | Rapport : **option A retenue** — le bouton ouvre la page pré-remplie, aucun compte GitHub dans Kepik | le navigateur fournit la session ; zéro secret stocké, zéro serveur | en cours |
| 2026-12-23 | **Option C (relais serveur) refusée** | exige un service, un bot token, de l'anti-spam et une politique de confidentialité ; rend l'envoi automatique et irréversible | refusé |
| 2026-12-23 | **Option B (device-flow) reportée** à un chantier « intégration GitHub » | ce n'est pas un bouton : login, stockage du token dans le vault existant, scopes, révocation, « poster en mon nom ». Un projet, pas une slice | reporté |

## Refusé, avec la raison

| Proposition | Raison du refus |
|---|---|
| StateBlock structuré neuf | il existe déjà (`workstate_render.rs`) et tournait |
| Schéma de faits / graphe de connaissances | aucun gain mesuré dans la littérature |
| Paging type MemGPT | capacité oui, gain de résolution non démontré |
| Résumeur LLM propriétaire de l'objectif | 0 % → 30–59 % de violations (Governance Decay) |
| Troncature des résultats d'outils | succès 98,6 % → 47,2 %, coût ×2 |
| Extraction de règles par le modèle | pas de corpus étiqueté, jugement circulaire |
| Découpler les `call_id` du compteur de journal | 78 assertions en dur, contrat de compat Python, aucun bénéfice produit |
| Réécrire les 42 tests de séquence | ils protègent le replay bit-stable : vrai contrat |
