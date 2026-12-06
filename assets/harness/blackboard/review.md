# Assurance Qualité : [Titre tiré de specs.yaml]

## 1. Verdict & Signaux Automatisés (Harnais)

- **Verdict QA** : `APPROVED` | `CHANGES_REQUESTED`
- **Suite de tests existante (Harnais)** : `PASS` | `FAIL` ([commande exécutée +
  code retour])
- **Scope du `git diff`** : [Liste courte des fichiers modifiés/créés]

## 2. Conformité aux Objectifs (`specs.yaml`)

- **OBJ-1** : `CONFORME` | `NON-CONFORME` | `PARTIEL`
  - *Preuve dans le diff* : `src/chemin/fichier.rs:42` — [Constat factuel]
- **OBJ-2** : ...

## 3. Tests Critiques & Edge Cases (`tester`)

- **Tests ajoutés / exécutés** :
  - `tests/test_nom.rs` (`cargo test ...` $\rightarrow$ `PASS`) : couvre [cas
    limite de la section 4 de `specs.yaml`]
- **Trous de couverture critiques** : [Aucun | Description précise si un edge
  case de `specs.yaml` n'est pas testé]

## 4. Anomalies Détectées

### Bloquantes (Déclenchent la passe de correction `lead`)

- **[BUG-1]** `src/chemin/fichier.rs:88` — [Description factuelle du défaut,
  faille, silent failure ou violation de `specs.yaml`]
  - *Correction attendue* : [Résultat cible vérifiable, sans dicter
    l'implémentation]

### Non-bloquantes (Informatives pour l'utilisateur — pas de passe `lead`)

- **[NOTE-1]** `src/chemin/fichier.rs:12` — [Remarque mineure de style ou
  d'optimisation non critique]
