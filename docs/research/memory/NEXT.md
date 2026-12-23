# Kepik — prochaine session

Copie-colle ceci pour reprendre.

---

Reprends le travail sur Kepik.

**Contexte** : worktree `C:\Users\Dysis\Documents\Projects\kepik-loop-guard`, branche `fix/loop-guard`.
Lis d'abord `docs/research/memory/REPRISE.md` et `docs/research/memory/DECISIONS.md`.

**État** : 1918 tests core verts, 11 tests rapport verts, 96 tests CLI verts,
384 tests démon verts, fmt et clippy propres. Dernier commit livré : `8b25bbf`.

**Livré** : `diagnostics::report` (`783d99d`), la correction de redaction
(`dc24999`), et la commande `kepik report --session <id>` (`8b25bbf`).

**Prochaine tâche** : le bouton dans le TUI/desktop. La fonction à appeler est
`kepik_core::diagnostics::report::build` — mais le TUI est **daemon-only** : il
faut exposer la commande côté démon (RPC) ou faire produire le rapport par le
démon, pas appeler `kepik-core` depuis le TUI. Lire `AGENTS.md` avant.

**Après** : P3 (provenance des réglages), puis les mensonges visibles (label 120
vs 32, `KEPIK_SUBAGENT_STALL_S` inerte).

**Règles** : écrire le test avant d'annoncer un défaut. Pas de push. Pas de
`git reset --hard` ni `git clean -fd`.

---

## Ce qu'il ne faut pas refaire

- Ne pas ré-introduire d'extraction de contraintes par lexique (supprimée, preuve dans `DECISIONS.md`).
- Ne pas remettre de plafond total d'étapes (0 arrêt réel sur 165 sessions).
- Ne pas « corriger » le `120` : c'était une hallucination du modèle, pas un réglage.
- Ne pas toucher aux `call_id` dérivés du compteur de journal (contrat de replay).
