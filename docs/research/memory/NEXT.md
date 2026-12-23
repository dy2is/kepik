# Kepik — prochaine session

Copie-colle ceci pour reprendre.

---

Reprends le travail sur Kepik.

**Contexte** : worktree `C:\Users\Dysis\Documents\Projects\kepik-loop-guard`, branche `fix/loop-guard`.
Lis d'abord `docs/research/memory/REPRISE.md` et `docs/research/memory/DECISIONS.md`.

**État** : 1918 tests core verts, 11 tests rapport verts, 384 tests démon verts,
fmt et clippy propres. Dernier commit livré : `783d99d`.

**Livré** : `diagnostics::report` (allowlist + double garde fail-closed, 3 mutations
tuées) et la correction de redaction (`dc24999`, 3 mutations tuées).

**Prochaine tâche** : brancher `kepik report --session <id>` dans la CLI
(`crates/kepik-cli/src/main.rs`). Le module n'a **aucune surface** aujourd'hui :
il faut lire le journal de la session, remplir `ReportInput` (version depuis
`kepik-updates::version()`, os/arch, modèle, session_id, events), appeler `build`,
écrire le Markdown dans un fichier et afficher l'URL pré-remplie. Refus → message
clair, jamais d'URL.

**Après** : bouton TUI/desktop, puis P3 (provenance des réglages).

**Règles** : écrire le test avant d'annoncer un défaut. Pas de push. Pas de
`git reset --hard` ni `git clean -fd`.

---

## Ce qu'il ne faut pas refaire

- Ne pas ré-introduire d'extraction de contraintes par lexique (supprimée, preuve dans `DECISIONS.md`).
- Ne pas remettre de plafond total d'étapes (0 arrêt réel sur 165 sessions).
- Ne pas « corriger » le `120` : c'était une hallucination du modèle, pas un réglage.
- Ne pas toucher aux `call_id` dérivés du compteur de journal (contrat de replay).
