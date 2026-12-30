# Plan d'optimisation du harnais (Explorer / Outliner / Dev)

## Contexte et diagnostic

Analyse initiale sur un run de 50m56s (`.penpen/harness/logs.csv`) :
- `_explorer` : 147 rounds, 1 920 418 tokens d'entrée non cachés, 12 compressions.
- `_outliner` : 91 rounds, 644 489 tokens d'entrée non cachés, 1 compression.
- `read_exploration` sans `name` ne retournait que `explorations-*.md`, rendant invisibles les fiches nommées de Phase 1.
- Chaque `write_outline` consommait un round LLM supplémentaire juste pour accuser réception de `{"status": "written"}`.
- `src/harness/agents/delegate.rs` ne retirait pas les blocs `<think>` en tête de la réponse retournée au parent (contrairement à `src/chat/delegate.rs:202`).
- L'outline est déjà injecté dans le message initial de `_dev` (`src/harness/agents/delegate.rs:172` → `src/harness/board/backlog.rs:1293-1302`), mais les prompts l'incitaient à lire d'abord l'architecture puis à relire largement les fichiers.

## Déjà fait (avant ce plan)

- [x] Compressions désactivées par configuration pour `_explorer` et `_outliner` (`src/harness/agents/delegate.rs:617`).
- [x] Description de `run_read` clarifiée (`e799318`).

## Lot 1 — Correctifs rapides (terminé)

- [x] **1. Corriger `read_exploration` (`src/harness/agents/blackboard_tools.rs`, `assets/harness/tools/read_exploration.yaml`)**
  - Sans `name`, inclure tous les fichiers `.md` de `explorations/` (pas seulement `explorations-*.md`), triés par nom.
  - Ajouter le paramètre optionnel `list_only: bool` pour obtenir uniquement un index léger (`file` + première ligne non vide) sans charger tous les corps.
  - Conserver le comportement par défaut (`list_only: false`) pour la compatibilité avec `src/harness/flow/pipeline.rs:2435` et les autres agents.
- [x] **2. Donner `read_exploration` à `_explorer` (`src/harness/agents/assets.rs`, `assets/harness/agents/explorer/messages.md`)**
  - Les sessions `_explorer` restent jetables (`src/harness/agents/delegate.rs:107-123`).
  - `_explorer` consulte l'index (`list_only: true`) avant de ré-explorer le dépôt et n'ouvre que les fiches pertinentes avec `name`.
- [x] **3. Court-circuiter après `write_outline` réussi (`src/harness/agents/delegate.rs`, `src/harness/pipeline_tests/outline.rs`)**
  - Sortir immédiatement de la boucle lorsque `role == "outliner"` et qu'un appel `write_outline` retourne `status == "written"`.
  - `assistant_msg` reste poussé dans la session persistante `outliner-{task_id}` avant le `break`, pour que les compléments ultérieurs (`missing_scope`, échec d'oracle) fonctionnent normalement.
- [x] **4. Retirer `<think>` uniquement sur le retour parent (`src/harness/agents/delegate.rs`)**
  - Appliquer `strip_think_tag` sur `final_text` retourné au parent (aligné sur `src/chat/delegate.rs:202`).
  - Ne pas modifier `session.push_message` afin de préserver la continuité interne entre tours d'un même agent (en accord avec la littérature et les docs providers).
- [x] **5. Faire de l'outline la base explicite de `_dev` (`assets/harness/agents/dev/messages.md`, `assets/harness/agents/outliner/messages.md`)**
  - `_dev` démarre directement par les plages `path/file:start-end` de l'outline injecté et n'appelle `read_architecture` que si un doute d'architecture ou de contrat subsiste.
  - `_outliner` inclut plages exactes, signatures clés et tests impactés pour limiter les relectures complètes par `_dev`.

## Lot 2 — Persistance sélective entre phases et tâches (terminé)

- [x] **6. Explorations durables vs éphémères (`src/harness/board/folders.rs`, `src/harness/agents/blackboard_tools.rs`, `src/harness/flow/pipeline.rs`, `assets/harness/tools/write_exploration.yaml`, `assets/harness/tools/read_exploration.yaml`, `assets/harness/agents/explorer/messages.md`)**
  - Ajout de `explorations/pinned/` (`folders::pinned_explorations_dir`) et du paramètre `durable: bool` sur `write_exploration` et `read_exploration`.
  - `clear_explorations` préserve `pinned/` (et `plan/` dans la racine `explorations/`) aux transitions de phase/tâche.
  - Compteur auto-incrémenté `explorations-N.md` partagé entre éphémères et `pinned/` pour éviter les collisions ; `list_only: true` expose `{name, file, heading, durable}` et `read_exploration` accepte `durable` pour lever toute ambiguïté sur un nom personnalisé.
  - Dans `repl.rs` (`ask_explorer`), `snapshot_pinned_explorations` + `read_explorations_for_reply` joignent les fiches éphémères ainsi que toute fiche durable créée ou modifiée pendant l'appel, sans réinjecter tout l'historique `pinned/`.
- [x] **7. Cache de connaissances par fichier pour `_outliner` (`src/harness/agents/outline.rs`, `src/harness/agents/delegate.rs`, `assets/harness/agents/outliner/messages.md`)**
  - Session persistante par tâche (`outliner-{task_id}`) conservée.
  - Index léger `outline_cache.yaml` mis à jour automatiquement lors de `write_outline` (hors `already_done`), invalidé par `git hash-object` quand un fichier change.
  - Extraction stricte par chemin exact (`contains_path_exact`) : un fichier absent du corps de l'outline n'est pas mis en cache (pas d'attribution erronée du corps entier).
  - Réinjecté via `describe_request_with_cache` dans une section bornée `## Cached file notes (unchanged since last outline)`.

## Lot 3 — Garde-fous optionnels (terminé)

- [x] **8. `max_rounds_before_nudge` configurable par rôle (`src/config/settings.rs`, `src/harness/agents/delegate.rs`, `src/harness/flow/pipeline.rs`, `src/config/tests.rs`)**
  - Renommé `max_rounds` en `max_rounds_before_nudge` (défaut `-1`, surcharge `code.agents.<role>.max_rounds_before_nudge` via `HarnessSettings::max_rounds_before_nudge_for(role)`).
  - Remplacement de la coupure sèche par un nudge unique de synthèse (`max_rounds_nudge`) invitant l'agent à boucler proprement sans tronquer la réponse retournée au parent.
- [x] **9. Contournement de `_outliner` pour les tâches de validation seule (`src/harness/board/backlog.rs`, `src/harness/agents/outline.rs`, `src/harness/agents/delegate.rs`, `src/harness/agents/control.rs`, `src/harness/agents/blackboard_tools.rs`, `src/harness/agents/tools.rs`, `assets/harness/tools/{add_task,update_task,read_task}.yaml`, `assets/harness/agents/backlogger/messages.md`)**
  - Ajout du champ booléen `validation_only` sur `PlannedTask` / `TaskChange` / `add_task` / `update_task` / `read_task`.
  - `outline::close_if_validation_only` court-circuite `_outliner` et `_dev` lorsque le worktree est propre et que l'oracle passe déjà ; en cas d'échec, l'erreur est enregistrée en `scope_gap` afin que `_outliner` trace immédiatement les fichiers à corriger.
- [x] **10. Éviter les lectures de documents absents ou encore templates (`src/harness/agents/blackboard_tools.rs`, `assets/harness/agents/reviewer/messages.md`)**
  - Détection exacte (`is_template_document`) des documents encore à l'état de template initial : `read_audit`, `read_review` et `read_architecture` retournent `{file, status: "template", note}` au lieu de renvoyer le gabarit placeholder complet.
  - `_reviewer` est invité à n'appeler `read_review` que lorsque le prompt signale une revue précédente.

## Suivi de mesure

Après exécution d'un run de référence suite au Lot 1, comparer dans `.penpen/harness/logs.csv` :
- nombre de rounds et tokens non cachés de `_explorer`, `_outliner` et `_dev` ;
- nombre de rounds `_outliner` par tâche (suppression du round post-`write_outline`) ;
- taille moyenne des retours `delegate_end` transmis aux parents ;
- durée totale du run.

## Bilan Bench 2 & pistes post-Bench 2 (en attente de décision)

Comparaison sur `51b82a8` (`mistral:mistral-5-nano` des deux côtés) :
- Standalone (`feat/vim-motions`, `feb9544`) : 5 fichiers, `+349/-22`, **4 nouveaux `#[test]`**, 8m57s, `$0.2205` (+ `$0.0058` compression).
- Harnais (`penpen/feat/vim-motions`, `fe0542a`) : 7 fichiers, `+1212/-25` (~84 % de lignes de tests), **32 nouveaux `#[test]`** (8× plus), 25m08s, `$0.3510`, 3 `review_skipped`.

Facteurs de contexte à ne pas oublier :
- Bench 2 a été lancé directement avec `"ask no questions, write the specs and go"`, ce qui a court-circuité le dialogue de spécification (et favorisé la création d'`OBJ-11` / `D-3/T-9`).
- Le run tournait sans revue de livrables (`review_deliverables: false`, donc 3 `review_skipped`).

Constats et pistes retenus :
1. **Conscience globale du pipeline (notamment pour `_planner`)** :
   - Les prompts mentionnent brièvement `_reviewer` / `_tester`, mais `_planner` et les autres rôles n'ont pas une carte claire de qui fait quoi dans tout le harnais (ce qui est déjà couvert par `_tester` et `_reviewer` en aval).
   - Ajouter une vue synthétique du pipeline et du partage des responsabilités (spécialement sur les tests et la validation) dans les prompts de pilotage/planification.
2. **Stratégie tests dev vs prod (écrémage par `_reviewer`)** :
   - Les consignes purement textuelles (`ce71fdd`, `51b82a8`) n'ont pas suffi à éviter l'inflation de tests commités : `specifier/messages.md` n'avait pas été modifié et les incitations structurelles (`every OBJ-x belongs to a deliverable`, `examples` copiés dans chaque tâche, section `Tests` dans chaque outline) poussent à empiler des tests unitaires.
   - Piste privilégiée : distinguer les **tests de vérification temporaires** (utiles pendant dev/exec pour fiabiliser l'implémentation, comme le rôle de `_tester`) de la **suite minimale persistée en prod** — soit en gardant des tests riches en phase d'exécution puis en faisant écrémer/consolider par `_reviewer` avant le merge final (avec exécution de la suite temporaire robuste pendant la revue), soit en bloquant les tâches purement test-only non demandées.
   - Ajouter un garde-fou mécanique dans `check_report` (`src/harness/agents/tools.rs`) pour signaler toute modification/suppression d'assertions ou de fonctions `#[test]` existantes (ex. assertion modifiée dans `src/tui/view.rs` pendant Bench 2).
3. **Workflow `_explorer` / docs externes → `_outliner` et `_dev`** :
   - `command_policy.rs` bloque `~/.cargo/registry/src` (hors projet).
   - `explorer/messages.md` demande d'écrire les docs d'API externes en `durable: true` (`explorations/pinned/`), mais ni `_outliner` ni `_dev` n'ont `read_exploration`, et `explorations/pinned/` ne leur est jamais injecté.
   - `_dev` ne peut demander de l'aide qu'en reportant une tâche `blocked` (ce qui consomme une tentative et un tour `_lead`).
   - Piste : exposer `read_exploration` / `pinned/` à `_outliner` et `_dev`, et envisager un canal `request_info` sans échec de tâche vers `_lead` → `_explorer`.
4. **Validation utilisateur des comportements UI/TUI & revue d'intégration** :
   - Distinguer explicitement les comportements observables par l'utilisateur (rendu terminal, DECSCUSR, focus clavier, couleurs de bordure) à vérifier en revue/manuellement.
   - Enrichir `reviewer/messages.md` avec l'audit d'intégration cross-tâches (`app.rs` ↔ `view.rs` ↔ `runner.rs`) et la revue des tests/assertions existants modifiés.
5. **Latence clavier TUI (traité indépendamment)** :
   - `draw_circuit_pane` appelait `buf.render_lines(...)` sur tout l'historique à 60 FPS (`FRAME_POLL = 16ms`) et clonait l'intégralité de `last_copy_lines` même sans changement.
   - Corrigé par un cache incrémental préfixe dans `CircuitBuffer` (`src/tui/buffer.rs`) et un découpage viewport dans `draw_circuit_pane` (`src/tui/view.rs`).

## Principes directeurs & renommage `PenX` (note de travail)

### Renommage envisagé (une syllabe après `Pen`, rythme PenPen / PenGuin)

| Rôle actuel | Nouveau nom |
| --- | --- |
| `_specifier` | `PenSpecs` |
| `_auditor` | `PenCheck` |
| `_planner` | `PenPlan` |
| `_backlogger` | `PenScribe` |
| `_explorer` | `PenSearch` |
| `_outliner` | `PenTrace` |
| `_dev` | `PenDev` |
| `_fixer` | `PenFix` |
| `_lead` | `PenBuild` |
| `_reviewer` | `PenCare` |
| `_tester` | `PenTest` |
| `coder` (agent autonome embarqué, `assets/agents/coder.md`) | `PenCode` |
| `researcher` (sous-agent autonome web, `assets/agents/researcher.md`) | `PenWeb` |
| `reviewer` (sous-agent autonome read-only, `assets/agents/reviewer.md`) | `PenLens` |

### Constats issus de la trace des 32 `#[test]` de Bench 2 (`51b82a8..penpen/feat/vim-motions`)

- 2 commits 100 % tests sans aucune ligne de production (`4ceb6b5`, `fe0542a` : +180 lignes à eux deux).
- Sur les 7 autres commits, le code de production reste petit (~200 lignes au total) et l'essentiel du diff est constitué de tests et helpers (`a16e1c6` : 9 `#[test]`, `4d736b0` : 7 `#[test]`, `45291c6` : 5 `#[test]`, `0abda41` + `27cc6f9` : 5 `#[test]`, `4a646c6` + `34a1462` : 3 `#[test]`).
- La surproduction est mécanique : `examples` copiés par `_backlogger` dans chaque tâche, `oracle` de test par tâche, section obligatoire `- **Tests**:` dans `_outliner` et `write_outline.yaml` (« tests included »), transmis ensemble à `_dev` via `build_task_context`.

### Principes retenus avant implémentation

- **Direction positive plutôt qu'interdictions** : nettoyer les prompts système et les descriptions d'outils (notamment les listes `Refused:` dans `assets/harness/tools/run_read.yaml`) pour décrire clairement le rôle de chacun et ce que chaque outil fait, en gardant les garde-fous mécaniques côté Rust.
- **Orientation système sobre (sans annuaire inter-agents)** : donner à chaque rôle sa place dans le harnais en 5 phases (`Spécification`, `Audit`, `Planification`, `Exécution`, `Review`), son contrat d'entrée et ce que la phase suivante prend en charge — sans nommer tous les autres agents ni inciter à des échanges hors graphe d'outils.
- **`PenSpecs` et `PenPlan` conservés sur le fond** : les `examples` restent dans les specs et servent à `PenScribe` pour définir l'`oracle` de chaque tâche, sans être recopiés dans la description destinée à `PenDev`.
- **Conserver un `oracle` par tâche** comme filet de rebond concret pour `PenDev`.
- **Annexer les explorations durables aux livrables** : permettre à `PenPlan` de lier ses livrables à des fiches `explorations/pinned/` spécifiques (ex. APIs externes, conventions), afin que `PenTrace` et `PenDev` les reçoivent directement sans deviner ni recompiler à l'aveugle.
- **Recentrer `PenTrace` (`_outliner`)** : tracer la carte d'horizon de `PenDev` (où modifier, qui appelle, qui dépend) sans prescrire ni inventer de tests.
- **Garder `PenCare` (`_reviewer`) et `PenTest` (`_tester`) comme assurance raisonnable** : quelques scénarios E2E ciblés sur l'intégration réelle et les comportements critiques observables, sans déplacer les 1 200 lignes vers `PenTest`.
- **Seuil futur de routage** : une fois le coût fixe du harnais optimisé, pouvoir orienter les petites demandes directement de `PenSpecs` vers `PenCode` plutôt que vers le pipeline complet.

### Statut d'implémentation (Lot 4 — direction positive & annexes de livrables)

- [x] **Lot A — Direction positive & flux aval (`assets/harness/agents/**`, `assets/harness/tools/**`, `src/harness/agents/assets.rs`)**
  - `<position>` harmonisé sur le modèle 5 phases (Spécification 1/5, Audit 2/5, Planification 3/5, Exécution 4/5, Review 5/5) sans annuaire inter-agents ni formulation négative ; test `every_agent_knows_its_place` aligné.
  - `backlogger` : utilise `examples` pour concevoir un `oracle` précis et garde la `description` centrée sur le comportement à implémenter.
  - `outliner` + `write_outline.yaml` : carte d'horizon pure (`Critical path`, `To change`, `Affected`), sans section `Tests` prescrite.
  - `dev` + `report_task.yaml` : focus implémentation de production validée par l'`oracle` (+ lecture de `## Referenced explorations`).
  - `reviewer` + `tester` + `ask_tester.yaml` : assurance raisonnable via quelques scénarios E2E ciblés.
  - `run_read.yaml` : description positive (retrait de la liste `Refused:`).
- [x] **Lot B — Explorations durables annexées aux livrables (`src/harness/board/backlog.rs`, `src/harness/agents/blackboard_tools.rs`, `src/harness/agents/delegate.rs`, `assets/harness/tools/{add_deliverable,update_deliverable}.yaml`, `assets/harness/agents/planner/messages.md`)**
  - Champ optionnel `explorations: Vec<String>` sur `Deliverable` et `DeliverableChange`, validé via `clean_exploration_names`.
  - `describe_deliverable_explorations` injecte les fiches `explorations/pinned/` référencées dans le contexte de `outliner`, `dev` et `fixer`.
- [ ] **À suivre (lots séparés)** : renommage complet `PenX` et routage `PenSpecs → PenCode` selon un seuil calibré après un prochain benchmark.
