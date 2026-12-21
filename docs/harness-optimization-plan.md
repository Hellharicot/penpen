# Plan d'optimisation du harnais (Explorer / Outliner / Dev)

## Contexte et diagnostic

Analyse initiale sur un run de 50m56s (`.penpen/harness/logs.csv`) :
- `_explorer` : 147 rounds, 1 920 418 tokens d'entrée non cachés, 12 compressions.
- `_outliner` : 91 rounds, 644 489 tokens d'entrée non cachés, 1 compression.
- `read_exploration` sans `name` ne retournait que `explorations-*.md`, rendant invisibles les fiches nommées de Phase 1.
- Chaque `write_outline` consommait un round LLM supplémentaire juste pour accuser réception de `{"status": "written"}`.
- `src/harness/delegate.rs` ne retirait pas les blocs `<think>` en tête de la réponse retournée au parent (contrairement à `src/chat/delegate.rs:202`).
- L'outline est déjà injecté dans le message initial de `_dev` (`src/harness/delegate.rs:172` → `src/harness/backlog.rs:1293-1302`), mais les prompts l'incitaient à lire d'abord l'architecture puis à relire largement les fichiers.

## Déjà fait (avant ce plan)

- [x] Compressions désactivées par configuration pour `_explorer` et `_outliner` (`src/harness/delegate.rs:617`).
- [x] Description de `run_read` clarifiée (`e799318`).

## Lot 1 — Correctifs rapides (terminé)

- [x] **1. Corriger `read_exploration` (`src/harness/blackboard.rs`, `assets/harness/tools/read_exploration.yaml`)**
  - Sans `name`, inclure tous les fichiers `.md` de `explorations/` (pas seulement `explorations-*.md`), triés par nom.
  - Ajouter le paramètre optionnel `list_only: bool` pour obtenir uniquement un index léger (`file` + première ligne non vide) sans charger tous les corps.
  - Conserver le comportement par défaut (`list_only: false`) pour la compatibilité avec `src/harness/repl.rs:2435` et les autres agents.
- [x] **2. Donner `read_exploration` à `_explorer` (`src/harness/assets.rs`, `assets/harness/agents/explorer/messages.md`)**
  - Les sessions `_explorer` restent jetables (`src/harness/delegate.rs:107-123`).
  - `_explorer` consulte l'index (`list_only: true`) avant de ré-explorer le dépôt et n'ouvre que les fiches pertinentes avec `name`.
- [x] **3. Court-circuiter après `write_outline` réussi (`src/harness/delegate.rs`, `src/harness/outline_tests.rs`)**
  - Sortir immédiatement de la boucle lorsque `role == "outliner"` et qu'un appel `write_outline` retourne `status == "written"`.
  - `assistant_msg` reste poussé dans la session persistante `outliner-{task_id}` avant le `break`, pour que les compléments ultérieurs (`missing_scope`, échec d'oracle) fonctionnent normalement.
- [x] **4. Retirer `<think>` uniquement sur le retour parent (`src/harness/delegate.rs`)**
  - Appliquer `strip_think_tag` sur `final_text` retourné au parent (aligné sur `src/chat/delegate.rs:202`).
  - Ne pas modifier `session.push_message` afin de préserver la continuité interne entre tours d'un même agent (en accord avec la littérature et les docs providers).
- [x] **5. Faire de l'outline la base explicite de `_dev` (`assets/harness/agents/dev/messages.md`, `assets/harness/agents/outliner/messages.md`)**
  - `_dev` démarre directement par les plages `path/file:start-end` de l'outline injecté et n'appelle `read_architecture` que si un doute d'architecture ou de contrat subsiste.
  - `_outliner` inclut plages exactes, signatures clés et tests impactés pour limiter les relectures complètes par `_dev`.

## Lot 2 — Persistance sélective entre phases et tâches (terminé)

- [x] **6. Explorations durables vs éphémères (`src/harness/folders.rs`, `src/harness/blackboard.rs`, `src/harness/repl.rs`, `assets/harness/tools/write_exploration.yaml`, `assets/harness/tools/read_exploration.yaml`, `assets/harness/agents/explorer/messages.md`)**
  - Ajout de `explorations/pinned/` (`folders::pinned_explorations_dir`) et du paramètre `durable: bool` sur `write_exploration` et `read_exploration`.
  - `clear_explorations` préserve `pinned/` (et `plan/` dans la racine `explorations/`) aux transitions de phase/tâche.
  - Compteur auto-incrémenté `explorations-N.md` partagé entre éphémères et `pinned/` pour éviter les collisions ; `list_only: true` expose `{name, file, heading, durable}` et `read_exploration` accepte `durable` pour lever toute ambiguïté sur un nom personnalisé.
  - Dans `repl.rs` (`ask_explorer`), `snapshot_pinned_explorations` + `read_explorations_for_reply` joignent les fiches éphémères ainsi que toute fiche durable créée ou modifiée pendant l'appel, sans réinjecter tout l'historique `pinned/`.
- [x] **7. Cache de connaissances par fichier pour `_outliner` (`src/harness/outline.rs`, `src/harness/delegate.rs`, `assets/harness/agents/outliner/messages.md`)**
  - Session persistante par tâche (`outliner-{task_id}`) conservée.
  - Index léger `outline_cache.yaml` mis à jour automatiquement lors de `write_outline` (hors `already_done`), invalidé par `git hash-object` quand un fichier change.
  - Extraction stricte par chemin exact (`contains_path_exact`) : un fichier absent du corps de l'outline n'est pas mis en cache (pas d'attribution erronée du corps entier).
  - Réinjecté via `describe_request_with_cache` dans une section bornée `## Cached file notes (unchanged since last outline)`.

## Lot 3 — Garde-fous optionnels (terminé)

- [x] **8. `max_rounds_before_nudge` configurable par rôle (`src/config/settings.rs`, `src/harness/delegate.rs`, `src/harness/repl.rs`, `src/config/tests.rs`)**
  - Renommé `max_rounds` en `max_rounds_before_nudge` (défaut `-1`, surcharge `code.agents.<role>.max_rounds_before_nudge` via `HarnessSettings::max_rounds_before_nudge_for(role)`).
  - Remplacement de la coupure sèche par un nudge unique de synthèse (`max_rounds_nudge`) invitant l'agent à boucler proprement sans tronquer la réponse retournée au parent.
- [x] **9. Contournement de `_outliner` pour les tâches de validation seule (`src/harness/backlog.rs`, `src/harness/outline.rs`, `src/harness/delegate.rs`, `src/harness/control.rs`, `src/harness/blackboard.rs`, `src/harness/tools.rs`, `assets/harness/tools/{add_task,update_task,read_task}.yaml`, `assets/harness/agents/backlogger/messages.md`)**
  - Ajout du champ booléen `validation_only` sur `PlannedTask` / `TaskChange` / `add_task` / `update_task` / `read_task`.
  - `outline::close_if_validation_only` court-circuite `_outliner` et `_dev` lorsque le worktree est propre et que l'oracle passe déjà ; en cas d'échec, l'erreur est enregistrée en `scope_gap` afin que `_outliner` trace immédiatement les fichiers à corriger.
- [x] **10. Éviter les lectures de documents absents ou encore templates (`src/harness/blackboard.rs`, `assets/harness/agents/reviewer/messages.md`)**
  - Détection exacte (`is_template_document`) des documents encore à l'état de template initial : `read_audit`, `read_review` et `read_architecture` retournent `{file, status: "template", note}` au lieu de renvoyer le gabarit placeholder complet.
  - `_reviewer` est invité à n'appeler `read_review` que lorsque le prompt signale une revue précédente.

## Suivi de mesure

Après exécution d'un run de référence suite au Lot 1, comparer dans `.penpen/harness/logs.csv` :
- nombre de rounds et tokens non cachés de `_explorer`, `_outliner` et `_dev` ;
- nombre de rounds `_outliner` par tâche (suppression du round post-`write_outline`) ;
- taille moyenne des retours `delegate_end` transmis aux parents ;
- durée totale du run.
