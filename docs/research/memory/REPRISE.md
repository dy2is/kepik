# Kepik — état de reprise

Dernière mise à jour : 2026-12-23
Branche : `fix/loop-guard` (worktree `C:\Users\Dysis\Documents\Projects\kepik-loop-guard`)
Base : `403feac` (origin/main) + commits ci-dessous.

---

## 1. Ce qui est livré et prouvé

| Commit | Contenu | Preuve |
|---|---|---|
| `8081b5c` | Retries 524 bornés (8/requête, 24/objectif) + plancher de backoff + `no_effect` mesuré | 1917 tests, 4 mutations |
| `737877f` | Arrêt sur absence de progrès — le détecteur tourne sur **tous** les tours | mutation M1/M2 |
| `500a4a4` | 3 invariants mémoire (kinds morts, producteur `<work-state>`) | 3 tests, mutations |
| `2988706` | **Revert** de l'extraction de contraintes par lexique | −387 lignes |
| `4d2d008` | **Plafond total supprimé** + journal dit 32 (pas 120) | 1918 tests, mutation |
| `a7d9bdc` | Refus de continuation remonté au client | 383 tests démon |
| `dc24999` | **Redaction** : prose plus mutilée, secrets base64 attrapés, clés `cookie`/`dsn`/`signature`/`webhook` veto | 4 tests neufs + 3 mutations |
| `67c8a62` | Test : l'acteur répond `indeterminate`, pas `accepted` | 384 tests démon |
| `783d99d` | **`diagnostics::report`** : rapport d'issue GitHub, allowlist + double garde fail-closed | 11 tests + 3 mutations |
| `8b25bbf` | **`kepik report --session <id>`** : première surface utilisable | 8 tests + 2 mutations |
| `1322475` | RPC démon `report` (le TUI est daemon-only) | 6 tests + 2 mutations |
| `448c478` | **Ctrl-O** dans le TUI : panneau avec l'URL | 1181 tests TUI |
| `e8449c9` | Ouverture du navigateur par l'ouvreur système, **sans dépendance** | 5 tests + 1 mutation |
| `24ee4e8` | Commande **`/report`** dans le TUI (plus besoin du raccourci) | 1191 tests + 1 mutation |
| `c2b8c74` | Desktop : action **uniquement dans le message d'échec** | 409 tests + 1 mutation |

**État final mesuré** : `cargo test -p kepik-core --locked --lib` = **1918 passed, 0 failed, 17 ignored**.
`cargo test -p kepik-core --locked --test diagnostics_report` = **11 passed**.
`cargo test -p kepik-daemon --locked --lib` = **384 passed, 0 failed, 6 ignored**.
fmt clean, clippy `-D warnings` clean.

---

## 2bis. Audit sécu du rapport (2026-12-23) — résultats prouvés

Un audit adversarial de `redact_for_diagnostics` / `contains_secret_pattern` a trouvé
des fuites réelles. Les trois premières ont été **prouvées par un test rouge** puis corrigées.

| Fuite | Preuve avant correction | État |
|---|---|---|
| `task-force` → `ta[REDACTED]` | `redact_for_diagnostics("task-force risk-based disk-usage")` = `ta[REDACTED] ri[REDACTED] di[REDACTED]` | corrigé (frontière de mot) |
| Clé AWS base64 intacte | `wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY` survivait au scrub **et** au détecteur | corrigé (forme base64 `{40,}`) |
| `cookie` non reconnu | `{"cookie":"sessionid=abc123def456"}` sortait verbatim | corrigé (6 clés ajoutées) |

**Leçon majeure** : élargir le jeu de caractères des jetons à `/` (le correctif « évident »)
a réécrit un `output_path` fonctionnel en `[redacted-by-kepik]` **dans le journal durable**.
C'est le test existant `engine::tests::exec_truncation_pointer_reaches_the_provider_tool_message`
qui l'a attrapé. D'où la règle : une forme base64 étroite, jamais un élargissement global.

**MUST-FIX restants pour le rapport** (transmis au sous-agent) :
1. Construire depuis les lignes parsées, jamais par scrubbing de texte brut.
2. Garde = `contains_secret_pattern(t) || redact_for_diagnostics(t) != t`, échec fermé.
3. Anonymiser : chemins → basename, session → empreinte, pas d'horodatage.
4. URL : encodage complet, plafond 4 000 chars, avis de sécurité **en tête**.
5. Ne jamais inclure le texte utilisateur (il peut contenir un mot de passe collé).

**Reste hors périmètre (slice ultérieur)** : hex mono-casse, préfixes `gho_`/`ghu_`,
PEM tronqué, chaînes de connexion, politique e-mail/IP/hostname.


---

## 2. Faits établis par l'audit (ne pas re-litiger)

### Sur la session `s_afd0f8a194034f66857e226701d3fd10`

- 8 messages utilisateur → **95 tours**, dont **87 reprises automatiques** (`continued_from_turn`).
- **0 événement `budget` avec axe `steps`** sur **165 sessions**. Les 4 « Budget exhausted (N/120 steps) » sont des lignes `kind:"assistant"` — **texte généré par le modèle**, pas des arrêts du harnais.
- Les seuls `budget` réels : **6 dépassements de `tokens`**, tous en sous-agents, tous avant facturation.
- **31 changements de modèle** dans la session, dont des bascules **automatiques** sur erreur 429.
- `permission_mode` changé **17 fois**, sans champ d'auteur.
- Objectif réel jamais perdu : `s6`/`s7` conservés verbatim de L5956 à L15844 (**90 tours**).
- Vrai échec : **`owed: 41` n'a jamais baissé**, et le modèle a répété 16 fois le même récit sans relire ce nombre.

### Corrections de diagnostic (mes erreurs, corrigées)

1. `constraints.rs` **supprimé** : gardait 2 phrases sur 10 du vrai prompt, ratait « Be autonomous », « Deploy multiple subagents », « Thoroughly investigate ».
2. Le « plafond 120 » **n'était pas la cause** : hallucination du modèle.
3. « Play accepté puis silence » **partiellement faux** : l'acteur répond déjà `delivery: "indeterminate"`. Ma correction `let _` est de la défense en profondeur.

---

## 3. Livré : `diagnostics::report` (`783d99d`)

| Fichier | Lignes |
|---|---|
| `crates/kepik-core/src/diagnostics/mod.rs` | 8 |
| `crates/kepik-core/src/diagnostics/report.rs` | ~445 |
| `crates/kepik-core/tests/diagnostics_report.rs` | 11 tests |

**API** : `build(ReportInput { version, os, arch, model, session_id, events })`
→ `Ready { markdown, issue_url }` ou `Refused { reason }`.

**Allowlist** (rien d'autre ne sort) : version, arch, os (4 valeurs), famille de
modèle (avant le premier `:` ou `/`), nombre d'événements, dernier `turn_end.reason`
(rédigé, 120 c.), dernier `error.stage`/`.classification` (jamais le message),
50 dernières lignes en `{n, kind}`, empreinte FNV-1a de la session.

**Double garde fail-closed** : `contains_secret_pattern` **et**
`redact_for_diagnostics(t) != t`. Les deux détecteurs se contredisent sur certaines
entrées, donc un seul ne suffit pas. Chaque garde a son test et sa mutation.

**URL** : `github.com/dy2is/kepik/issues/new?title=…&body=…`, encodage strict du jeu
non réservé (donc `&`/`#` ne peuvent pas injecter de champ), plafond 4 000 caractères,
avis de sécurité en **tête**. Aucun envoi : l'utilisateur clique.

**Bug trouvé à la relecture** : `normalize_os` testait `win` avant `darwin`, donc
tout Mac était rapporté comme Windows. Corrigé + test de régression.

**Suite** : bouton TUI/desktop sur la même fonction, puis P3.

---

## 3bis. Surface CLI (`8b25bbf`)

`kepik report --session <id> [--kepik-home <root>] [--out <path>] [--json]`

- Journal lu via le lecteur gardé de `quality report` (refuse les liens symboliques
  et les chemins hors de `<state>/sessions`). Rien n'est créé ni ajouté.
- Modèle = dernier enregistrement qui en porte un, sinon `"unknown"` — **aucun
  défaut inventé** (mutation : un défaut inventé casse 2 tests).
- `Ready` : **un seul** fichier écrit (`--out` ou `./kepik-report-<id>.md`), puis
  le chemin et l'URL imprimés tels quels.
- `Refused` : aucune URL, aucun fichier, code non-zéro (mutation : traiter le refus
  comme un succès casse 1 test).
- `--session` validé comme **un seul composant de chemin** avant la sonde
  d'existence (`../../etc` impossible).
- `report` n'est **pas** dans l'allowlist de démarrage.
- La golden `--help` a été mise à jour : c'est le contrat qui s'étend, l'assertion
  compare toujours la chaîne entière octet par octet.

---

## 3ter. Desktop (`c2b8c74`)

L'action **« Report this problem »** n'existe que dans le message d'échec déjà
affiché (ligne d'erreur, avis de blocage, ou carte de récupération). Session
saine → **rien n'est rendu**, donc aucune hauteur consommée.

`reportable()` (`conversation.rs:940`) exige : session attachée, pas un thread de
sous-agent, et dernier événement = `error` non superseded, ou `turn_end` en échec,
ou avis de récupération/incertitude. **Ne sont pas reportables** : `done`,
`interrupted`/`cancelled` (arrêt opérateur), `budget` (limite configurée).

Un seul RPC `report`, corrélé par id ; l'URL n'est ouverte que si elle est
http(s) sans espace ni caractère de contrôle, via `ctx.open_url` (la fonction
egui déjà utilisée par les liens du texte). Refus ou URL inutilisable → message
du démon, **aucune URL**. Aucune dépendance ajoutée.

---

## 4. À faire ensuite, par ordre

| # | Chantier | Pourquoi |
|---|---|---|
| 1 | **P3 — provenance** : champ `source` (`human`/`agent`/`default`) sur les lignes `meta` | 17 changements de `permission_mode` sans auteur |
| 2 | Interface : label dit **120**, code coupe à **32** | mensonge visible |
| 3 | `KEPIK_SUBAGENT_STALL_S` documentée mais **inerte** | doc mensongère |
| 4 | Secrets du journal **au repos** | mot de passe Proton en clair à `L13427` ; le rapport nettoie à l'envoi, pas le fichier |
| 5 | Politique de changement de modèle (31 bascules, dont 429) | cause probable du « il se confond » |
| 6 | **Option B (device-flow GitHub)** | chantier séparé : login, vault, scopes, révocation |

**Retiré de la liste** : « contexte bridé à 32 K ». Faux : le catalogue provider
fournit la fenêtre et gagne (`daemon.rs:4977-4982`, `discovery.rs:578-604` accepte
20 orthographes, `custom_provider_turn_wires_context_window_from_cached_catalog`
asserte 262 144). Le 32 768 n'est qu'un repli quand le provider ne déclare rien
**et** que le modèle est absent de la table statique.

---

## 5. Règles de travail (leçons)

- **Écrire le test AVANT d'annoncer un défaut.** Trois fois aujourd'hui l'analyse a menti, le test a dit vrai.
- **Un correctif sans test n'est pas un correctif.** P4 a été annoncé puis nuancé.
- **Ne pas reconstruire ce qui existe** : le StateBlock existait, `plan_age` existait, l'acteur répondait déjà.
- **Un agent ne doit pas pouvoir persister une limite.** C'est la règle issue de l'audit industriel.
- Jamais `git reset --hard` / `git clean -fd`. Jamais de push sans accord.

---

## 6. Commandes utiles

```bash
wsl -e bash -lc 'export PATH=/home/marty/.cargo/bin:$PATH; cd /mnt/c/Users/Dysis/Documents/Projects/kepik-loop-guard && cargo test -p kepik-core --locked --lib 2>&1 | tail -3'
wsl -e bash -lc 'cd /mnt/c/Users/Dysis/Documents/Projects/kepik-loop-guard && git log --oneline -8'
```
