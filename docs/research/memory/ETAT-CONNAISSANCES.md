# Kepik — Mémoire & Contexte : état des connaissances (vague 1)

Date: 2026-12-23
Statut: recherche en cours, vague 2 lancée.
Règle: FACT = mesuré dans le code/le journal. EVIDENCE = papier cité. PROPOSAL = choix d'ingénierie non prouvé.

---

## 1. Le problème observé (FACT — journal `s_afd0f8a194034f66857e226701d3fd10`)

| Mesure | Valeur |
|---|---|
| Durée | 13 h, 22 déc 2026 |
| Lignes de journal | 15 906 |
| Messages utilisateur | 8 |
| Tours | 95 (puis 9) |
| Reprises automatiques sans message | 87 |
| Retries | 685 (dont 660 HTTP 524) |
| Tokens d'entrée cumulés | 50 642 697 |
| Pic d'une requête | 551 186 tokens |
| Messages rejoués par itération | 1 962 |
| Résultats d'outils rejoués | 1 051 |
| Compactions journalisées | **0** |
| Objectif atteint | **NON** (`check-in OK 0`, `owed: 41` du début à la fin) |

Symptômes prouvés :
- Même conclusion (« token en 18,1 s ») réaffirmée **11 fois** sans re-mesure.
- Étape de plan `s4` réécrite **11 fois**, `done_when` **inchangé**.
- Dérive linguistique 0 % → **77 %** chinois, puis amélioration spontanée.
- Arrêt par texte final, gate d'honnêteté `unverified (missing_check_receipt)`.

---

## 2. Défauts de code prouvés (FACT)

| # | Défaut | Preuve |
|---|---|---|
| C1 | `constraints` passé en dur comme `&[]` → section contraintes **jamais rendue** | `context_pipeline.rs:1460-1461` ; cap 4 dans `workstate_render.rs:436-441` |
| C2 | Seuils de compaction calculés sur `context_window: None` → ne se déclenchent jamais au bon moment | `engine.rs:1564,1741,1874,1931,1973` ; `engine.rs:2001` |
| C3 | Compaction ne se déclenche qu'au-delà de la fenêtre entière, pas à un budget de travail | `context_assembly.rs:5853` ; `fold_span:1757-1786` |
| C4 | `episode` jamais émis → chaque tour re-dérive la même tranche | `context_assembly.rs:6077-6084` ; cutoff `:1732-1752` |
| C5 | `done_when` sans garde d'écriture unique | `plan.rs:59-67` (remplacement global), `:125-128` (parse sans garde) |
| C6 | `plan_age` consultatif, jamais bloquant | `engine.rs:3037-3045` |
| C7 | 3 kinds rendus sans producteur (`attempt`/`hypothesis`/`decision`) | `workstate_render.rs:747-963`, 0 `emit()` |
| C8 | `review::verified()` duplique le prédicat « vérifié » | `review.rs:946-958` vs `verified_effect.rs:139-161` |
| C9 | **4 producteurs** différents de `<work-state>` | `pager.rs:2129`, `context_assembly.rs:10128,13302`, `slate_legacy.rs:254` |
| C10 | 17 `#[allow(dead_code)]` avec doc annonçant 3 consommateurs inexistants | `verified_effect.rs` |
| C11 | Bloc d'état poussé **après** la transcription (position de faible saillance) | `engine.rs:3334` |
| C12 | `plan_age` désactivé sur le chemin enfant | `adaptive = turn_step_cap == Some(0) && budget.max_steps.is_none()` `engine.rs:2904` |
| C13 | `context_assembly.rs` = 21 869 lignes dont 69 % de tests | mesuré |

---

## 3. Ce qui a échoué, mesuré (EVIDENCE)

| Technique | Résultat | Source |
|---|---|---|
| Grande fenêtre = mémoire | longueur utile ≈ **50–65 %** de l'annoncée ; Mistral-Large 96,2 → **23,7** | RULER (NVIDIA) |
| NIAH comme métrique | **saturé**, inutile avec vrais distracteurs | Chroma Context Rot 2025 |
| Information au milieu | **53,8 %** < closed-book **56,1 %** | Lost in the Middle, TACL 2023 |
| Résumé LLM pour compacter | coût égal/pire, résolution pas meilleure, **supprime les contraintes** | JetBrains masking 2508.21433 ; Governance Decay 2606.22528 |
| Organisation de fichiers → meilleures réponses | **nul explicite** : « aucun agent ne convertit l'organisation en meilleures réponses » | 2607.26637 |
| Paging MemGPT comme gain de précision | capacité oui, **gain de résolution non démontré** | 2310.08560 |
| Oubli type Ebbinghaus | **contre-productif** | MemoryBank 2305.10250 |
| Réciter avant de résoudre | **+4 %** seulement | EMNLP 2025 Findings |
| Ledger « fait → preuve → horodatage » | **aucun bénéfice mesuré** trouvé | — |
| SWE-bench Verified | **59,4 %** des tâches auditées ont des tests défectueux | OpenAI 2026 |
| Terminal-Bench | ne déclenche **même pas une compaction** | CompactionBench preprint |

---

## 4. Ce qui marche, mesuré (EVIDENCE)

| Technique | Effet | Source |
|---|---|---|
| **Épingler les contraintes hors compaction** | violations **0 % → 30 %** (59 % pire) ; **0 %** si épinglées | 2606.22528 (1 323 épisodes, grading déterministe) |
| **Masquer plutôt que résumer** | **÷2 coût**, résolution égale ou **+2,6 pts** hybride | 2508.21433, NeurIPS 2025, 5 configs |
| **Ajouter, ne pas réécrire** | **+10,6 %** agents, +8,6 % finance | ACE 2510.04618 |
| **Temporal KG / versionner les faits** | **+18,5 %** LongMemEval, −90 % latence | Zep 2501.13956 (preprint, 1 labo) |
| **Rétention mémoire (LongMemEval)** | full-context perd **~30 %** sur interaction longue | ICLR 2025, 2410.10813 |
| Compaction observée | prompt **−72,9 %**, cache **−57,8 %**, 7,8 % des sessions = **44,2 % des tokens** | CompactionBench preprint |

---

## 5. Principes qui survivent, par ordre de preuve

1. **Jamais un résumeur propriétaire de la politique** — épingler les contraintes hors du chemin de compaction.
2. **Masquer plutôt que réécrire** — garder l'observation verbatim, l'élider ; ne jamais la remplacer par de la prose.
3. **Ajouter, ne pas réécrire** — la réécriture itérative cause l'effondrement du contexte.
4. **Entrée courte = moins de taxe** — longueur est une taxe en soi.
5. **Ordre compte** — épingler la preuve à côté de la question.
6. **Versionner, marquer périmé, ne pas supprimer.**
7. **Externaliser l'état dans un fichier à schéma** (JSON > Markdown).
8. **Organiser pour le coût, pas pour la précision** — la seule promesse honnête.

---

## 6. Vague 2 — systèmes industriels et échecs réels

### 6.1 Correction d'attribution (vague 2)

Le système mémoire « Tencent » couramment cité comme excellent est **A-MEM**, et il n'est
**pas** de Tencent : Rutgers University + AIOS Foundation (Weng, Xu, Mei, Gao, Tan, Zhang,
Liang), NeurIPS 2025. Le véritable papier mémoire de Tencent est **MemoryOS**
(Ji & Zhao, Tencent AI Lab + BUPT), EMNLP 2025.

### 6.2 Fiabilité des systèmes industriels

| Système | Org | Verdict | Raison |
|---|---|---|---|
| Zep / Graphiti | Zep Software | **Solide** | Seul papier qui réfute son propre benchmark : « 60 messages, tient dans une fenêtre ». Bi-temporal correct pour les faits muables. |
| HippoRAG 2 | OSU NLP, ICML'25 | **Solide** | Benchmarks publics tiers, publie ses résultats négatifs. |
| MemoryOS | Tencent AI Lab, EMNLP'25 | **Architecture saine** | Paging par « chaleur » réel. Le +49 % F1 est relatif à un petit baseline. |
| Mem0 | Mem0 | **Chiffres gonflés** | Le « 91 % plus rapide » compare à full-context, qui a **meilleure précision** (72,90 vs 66,88) dans son propre tableau 1. |
| A-MEM | Rutgers + AIOS | **Non reproductible** | Aucune ablation des 2 mécanismes ; dépôt #10 admet ne pas reproduire. |
| MemOS | MemTensor + SJTU | **À rejeter** | v1 **zéro expérience** ; v2 benchmarke des concurrents configurés par l'auteur. |

### 6.3 Invalidation des métriques mémoire (vague 2)

- Audit LoCoMo : **99 erreurs de ground-truth / 1 540 questions** (6,4 %), plafond ≈ 93,6 %.
- Le juge GPT-4o-mini accepte **62,81 %** de réponses volontairement fausses → tout écart
  < ~63 % sur l'axe juge est du **bruit**.
- LongMemEval-S : 115 k tokens tiennent dans une fenêtre 200k–1M → mesure la gestion de
  contexte, pas la mémoire.
- Zep a été réévalué 84 % → **58,44 %** (25,6 pts d'inflation auto-déclarée).

### 6.4 Échecs industriels documentés (code livré)

| Système | Échec | Chiffre | Statut |
|---|---|---|---|
| Codex #14589 | Compaction jette **tous** les résultats d'outils | 79,3 % → **0 %** après 1ʳᵉ compaction ; 6,9 % après 2ᵉ | « working as intended » |
| Codex #64227 | Boucle : sortie tronquée → compact → reprise → compact | `git status` n'atteint jamais le modèle | non corrigé |
| OpenHands #7345 | Re-résume son propre résumé | 12 condensations pour **1** appel utile | fermé (correctif) |
| Claude Code #51088 | Boucle de compaction infinie | **15 compactions** une nuit, jusqu'à épuisement | patch proposé |
| Cline #10637 | Compacte **même désactivé**, sans avertir | barre 90k→60k, travail refait | **ouvert** |
| Aider #1587 | repo-map **désactivé** silencieusement sur gros dépôt | fonction coupée, pas dégradée | contournement |
| Mem0 #4099 | Mémoires hallucinées depuis des messages **vides** | — | PR ouvert |
| Letta #957 | « Memory context limit exceeded », boucles | résumé remplace le contenu sans rappel | non corrigé |

### 6.5 La mesure qui change le levier (REALM 2026, 954 épisodes / 4 891 requêtes)

| Composant du coût | Part |
|---|---|
| Schémas d'outils | **69,1 %** |
| Résidus de résultats d'outils | 16,9 % |
| Écho de sortie assistant | 6,5 % |
| **Historique roulant** | **2,0 %** |

**Tronquer les résultats à 600 caractères : succès 98,6 % → 47,2 %, coût ×2.**
Conséquence : le levier de coût est la **taille des schémas d'outils**, pas le plafonnement
de l'historique. Plafonner le tail dégrade sans économiser.

### 6.6 Multi-tour et répétition de prompt

- Dégradation multi-tour mesurée : **39 %** de baisse moyenne (arXiv 2505.06120) — due à
  l'engagement précoce, pas à la longueur. Plus de contexte n'aide pas.
- **Répétition de prompt** : améliore Gemini/GPT/Claude/DeepSeek **sans tokens ni latence
  supplémentaires** (arXiv 2512.14982).
- Dérive d'instruction mitigée par répétition du prompt système (COLM 2024), mesuré.

---

## 7. Décisions provisoires (à confirmer après vague 2)

| # | Action | Statut |
|---|---|---|
| 1 | Brancher `constraints` (C1) | retenue |
| 2 | `done_when` écrit une fois (C5) | retenue |
| 3 | Compaction à 0,55 + journaliser `freed=0` (C2/C3/C4) | retenue |
| 4 | Tail plafonné, transcript n'est plus la source (C11) | retenue |
| 5 | `plan_age` bloquant (C6) | retenue |
| 6 | Masquer, pas résumer | retenue |
| 7 | Invariants testés (C7/C8/C9/C10) | retenue |
| — | StateBlock neuf / schéma de faits / record_fact | **rejetés** (sur-ingénierie, non prouvés) |
| — | Graphe de connaissances, paging MemGPT | **suspendus** (pas de gain démontré) |
