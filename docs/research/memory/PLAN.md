# Kepik — Plan mémoire & contexte A→Z

Date: 2026-12-23
Base: branche `fix/loop-guard` (403feac + 8081b5c).
Règle d'écriture: FACT = mesuré dans ce dépôt. EVIDENCE = papier/code externe cité.
PROPOSAL = choix d'ingénierie non prouvé, retirable.

---

## 0. Le diagnostic, en une phrase

La session de 13 h n'a pas échoué par manque de mémoire : elle avait 551 k tokens sous les
yeux. Elle a échoué parce que **rien ne comptait les tours sans nouveau reçu**, et parce que
les 4 garde-fous existants **ne pouvaient pas se déclencher** (contraintes non branchées,
fenêtre de contexte inconnue, compaction jamais déclenchée, `episode` jamais émis).

Corollaire mesuré (REALM 2026) : **76,6 % du coût est le préfixe fixe**, dont 69,1 % de
schémas d'outils. L'historique roulant ne pèse que **2,0 %**. Tout le travail sur le tail
est donc marginal ; le levier réel est ailleurs.

---

## 1. Ce qu'on ne fera pas (et pourquoi)

| Rejeté | Raison |
|---|---|
| StateBlock neuf / schéma de faits avec graphe | Le bloc existe (`workstate_render.rs`) ; la littérature ne montre aucun gain mesuré pour les graphes de faits |
| Résumeur LLM propriétaire de l'objectif | Governance Decay : 0 % → 30–59 % de violations mesurées |
| Paging type MemGPT | Capacité oui, **gain de résolution non démontré** |
| Oubli progressif type Ebbinghaus | Contre-productif pour l'objectif |
| Troncature des résultats d'outils | Mesuré nuisible : succès 98,6 % → 47,2 %, coût ×2 |
| Plafonnement agressif du tail | Levier de 2 % seulement ; dégrade sans économiser |
| `done_when` figé sans révision | Gèle une correction utilisateur légitime |
| Masquage sans outil de rappel | Crée une boucle **indétectable** |
| Rétractation automatique par le moteur | Retracte la valeur mesurée au profit d'une hypothèse plus récente |
| « Réparer » la dérive de langue | Elle s'est corrigée seule ; pas de défaut prouvé |

---

## 2. Le modèle de mémoire cible

Six kinds, tous **append-only** dans le journal. Aucun objet mutable sur place.

| Kind | Qui écrit | Disposition |
|---|---|---|
| `objective` | moteur (depuis un `user`) | **épinglé**, jamais résumé, versionné par `superseded_by` |
| `constraint` | moteur (extrait du tour utilisateur) | **épinglé**, hors chemin de compaction, cap 12 |
| `step` + `done_when` | modèle (texte/statut) ; moteur (hash, `verified`) | **écriture unique par époque**, révision par ajout |
| `claim` | modèle (valeur) ; moteur (preuve `ev`) | **jamais supprimé** ; périmé = `superseded_by` |
| `attempt` | moteur | rendu en compteurs |
| `episode` | moteur (à la compaction) | audit seulement |

**Règle d'or** : un fait sans `evidence_ev` s'affiche `unmeasured:` — visuellement distinct
d'un fait mesuré. C'est la réponse au « 11 fois la même assertion ».

---

## 3. Ordre d'assemblage de la requête

```
SEAT 0  outils                        [préfixe cache] octet-stable
SEAT 1  système                       [préfixe cache] octet-stable
SEAT 2  <anchor> objectif+contraintes+done_when+langue   [préfixe cache]
SEAT 3  faits épinglés (cap 12)       [préfixe cache]
SEAT 4..N historique, corps masqués   [cache jusqu'au 1er masque]
SEAT N+1 preuve brute près de la question   [volatile]
SEAT N+2 keystone (état de travail)         [volatile]  ← DERNIER avant la question
```

Déplacement FACT (C11) : le keystone passe **de après la transcription à la fin**. Raison
EVIDENCE (TACL 2023) : milieu de contexte = 53,8 %, **moins que sans rien** (56,1 %).

---

## 4. Compaction

**Déclencheurs (le premier gagne)** : tokens > 45 % de la fenêtre effective, OU 12 requêtes
sans compaction, OU 8 Mio de journal depuis le dernier masque.

**Survit toujours** : objectif, contraintes, `done_when`, étapes vérifiées.
**Masqué** : corps d'outils hors fenêtre de protection, remplacés par
`<masked sha=… chars=… reopen: …>` — jamais par de la prose.
**Résumé par LLM** : **rien**. Compteurs déterministes uniquement.
**Incompressible** : le moteur **refuse la requête** et journalise
`compaction_incompressible` — il ne résume jamais l'objectif pour faire de la place.

Événement journalier obligatoire :
```json
{"kind":"context_compaction","trigger":"token|turn|bytes","before_tokens":N,
 "after_tokens":N,"masked_spans":[…],"protected_tokens":N,"incompressible":false}
```
FACT : il y en a **0** aujourd'hui. C'est la première chose à corriger.

---

## 5. Anti-re-dérivation

- Une assertion mesurée est appairée par le moteur à un `ev:` de reçu réel.
- Citer `(ev:412)` = citer un reçu, pas une mémoire.
- Contradiction : **on ajoute** une nouvelle ligne avec `superseded_by` ; les deux restent
  visibles (`⟂`). Le moteur ne choisit **jamais** un gagnant.
- Une assertion identique sans `ev` nouveau incrémente `repeat_assertions` — c'est le signal
  honnête de boucle.

---

## 6. Démarrage de tour et reprise

FACT : les 87 reprises n'ont rien vu (ni objectif, ni contraintes, ni plan).

Chaque tour, repris ou neuf, assemble **le même préfixe** depuis le journal. Bannière dans
l'anchor :

```
objective: … (resumed, request 43 of 95)
constraints: 3 pinned · language fr
resume: last verified step s3 (ev:412) · 41 steps owed · retry budget 0 (prior 660)
```

Un tour repris avec budget de retry à **0** ne doit **pas** émettre de requête provider : il
sort en `blocked_unverified` avec l'anchor comme rapport.

---

## 7. Slice par slice

| # | Slice | Fichiers | Test de preuve |
|---|---|---|---|
| **S1** | Journaliser `context_compaction` (avant/après, `freed=0`) | `context_assembly.rs` | une requête surdimensionnée journalise 1 ligne avec `after < before` |
| **S2** | Résoudre la fenêtre de contexte (supprimer `context_window: None`) | `engine.rs:1564,1741,1874,1931,1973,2001` | un moteur 200k compacte à 45 %, pas à 32k |
| **S3** | Brancher `constraints` (cap 12) | `context_pipeline.rs:1461`, `workstate_render.rs:439` | les contraintes apparaissent en SEAT 2 ; mutation = section vide |
| **S4** | `done_when` écrit une fois **par époque** + outil de révision | `tools/plan.rs:59` | 11 réécritures → 1 hash ; la 2ᵉ renvoie l'original |
| **S5** | Déplacer le keystone en dernier | `context_assembly.rs` | index keystone > index preuve ; octets du préfixe inchangés |
| **S6** | `claim` / `superseded_by` / `repeat_assertions` | `workstate_render.rs`, fold | contradiction affiche `⟂`, l'ancien reste visible |
| **S7** | Bannière de reprise + blocage budget 0 | `engine.rs:2880` | un journal repris à budget 0 n'émet aucune requête |
| **S8** | Compteur **tours sans nouveau reçu**, bloquant | nouveau module | ≥ N tours sans reçu → arrêt explicite, pas silencieux |
| **S9** | Langue épinglée (déterministe, jamais bloquante) | anchor | détecteur hors blocs de code, ratio journalisé |
| **S10** | Supprimer le slop : `review::verified`, 17 `allow(dead_code)`, 3 producteurs `<work-state>` | voir §8 | les invariants (I1–I6) passent |
| **S11** | Réduire les schémas d'outils | `tools/registry.rs` | mesure de la part du préfixe fixe |

**S1 d'abord** : coût zéro, change rien au comportement, rend tout le reste mesurable.
**S8 est le vrai correctif** : c'est le seul qui aurait empêché les 13 heures.

---

## 8. Invariants vérifiés mécaniquement

| # | Invariant | État aujourd'hui |
|---|---|---|
| I1 | Tout kind lu par le fold/render a un producteur | **échoue sur 3 kinds** |
| I2 | Aucun prédicat défini deux fois | **échoue** (`review::verified`) |
| I3 | Aucun `allow(dead_code)` sur un `pub(crate) fn` sans raison | **17 hits** |
| I4 | Un seul producteur de `<work-state>` | **4 aujourd'hui** |
| I5 | Module > 3000 lignes prod doit déclarer sa raison | `context_assembly` 6 866 prod |
| I6 | Tout consommateur cité dans une doc existe | **échoue (3 fantômes)** |

---

## 9. Ce qui est prouvé, parié, inconnu

**Prouvé (EVIDENCE, mesuré)** : épingler les contraintes (0 % → 30–59 % → 0 %) ; masquer
plutôt que résumer (÷2 coût) ; ajouter plutôt que réécrire (+10,6 %) ; contexte court
(13,9–85 % de dégradation) ; ordre compte (53,8 % < 56,1 %) ; répétition de prompt gratuite
et efficace ; tronquer les résultats est nuisible (−51 pts).

**Pari (PROPOSAL)** : le seuil de 45 % ; la fenêtre de 12 requêtes ; le cap de 12
contraintes ; le format `⟂ supersedes` ; le compteur de re-dérivation à un seuil donné.

**Inconnu (assumé)** : la littérature ne démontre **aucun** système « qui n'oublie rien ». Les
chiffres des éditeurs (Mem0, A-MEM, MemOS) ne sont pas répliqués indépendamment, et l'audit
LoCoMo montre que le juge accepte 62,81 % de réponses fausses. On ne s'appuiera donc **jamais**
sur un chiffre auto-déclaré.

---

## 10. Comment on prouve que ça marche

1. Rejeu du journal réel `s_afd0…` : S1 doit produire des lignes de compaction, S8 doit
   arrêter le tour avant la 4ᵉ reprise sans nouveau reçu.
2. Workload avec **≥ 5 compactions** : en dessous, on ne mesure rien (le piège Terminal-Bench).
3. **40 contraintes durables + 40 faits volatils** : tester les deux sens.
4. Deux échecs distincts : « jamais trouvé » vs « trouvé puis abandonné ».
5. Rejeu **sans appel modèle**, bit-stable sur ≥ 20 exécutions.
6. **Mutation** : retirer chaque garde doit faire échouer son test.

**Échec** si : < 5 compactions, mutation verte, rappel 1.00 avec re-dérivation > 0, ou
rappel 1.00 sur les faits volatils (le harnais n'oublie pas assez).
