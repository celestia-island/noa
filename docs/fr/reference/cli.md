# Référence CLI

`noa` est la porte d'entrée en ligne de commande côté espace de travail (dérivé clap ; `noa --help` pour la signature à jour). Toutes les commandes s'exécutent dans un dépôt ayant subi un `noa init`.

## Liste des commandes

| Commande | Usage |
|---|---|
| `noa init` | initialise le répertoire courant en dépôt noa (crée le répertoire de métadonnées `.noa`) |
| `noa status` | état de l'espace de travail courant : head, changements non validés, liste des espaces de travail |
| `noa log` | historique des instantanés de l'espace de travail courant (rendu tronqué + parcours de la chaîne de parents) |
| `noa snapshot` | opérations sur les instantanés (création / consultation) |
| `noa workspace` | gestion des espaces de travail : `workspace create <name>` (isolation par agent), changement, liste |
| `noa remote` | gestion des distants (add / set-url / list) |
| `noa push` / `noa pull` / `noa fetch` / `noa clone` | synchronisation avec le distant (sémantique compatible git) |
| `noa resolve <path>` | résout un chemin imbriqué en entrée d'arbre |
| `noa coauthor` | ajoute des co-auteurs à un commit (signature de collaboration entre agents) |
| `noa hook` | gère les hooks du dépôt (avec marque sentinelle, écrasement sûr des hooks existants) |
| `noa verify` | ajoute un enregistrement `verify.run/1` au journal d'agent de l'espace de travail courant (JSON via stdin ou `--file`) — écrivain CLI du registre de vérification |
| `noa sync` | opérations de synchronisation |
| `noa storage` | opérations du backend de stockage |
| `noa pr` | cycle de vie des PR (indépendant du forge) : `pr create` / `pr list` / `pr diff`, etc. |

## Flux de travail avec isolation par espace de travail

```bash
noa init
noa workspace create agent-a      # agent A's isolated workspace
# … edit inside the workspace …
noa snapshot -m "agent-a's changes"
noa log                           # sees only this workspace's parent chain
```

Plusieurs agents font chacun leur `workspace create`, sans jamais voir le head ni le contenu des autres — c'est la différence fondamentale entre noa et le flux de branches traditionnel : l'unité d'isolation est l'espace de travail, pas la référence.

## Coopération avec le serveur

Le push/pull/fetch/clone du CLI interopère avec le protocole intelligent `/git/*` du serveur (sémantique compatible git). Pour un distant authentifié, les variables d'environnement `NOA_GIT_USER` + `NOA_GIT_PASS` injectent les identifiants (injection pour clone/push/pull ; le token ne sert qu'au transport et **n'est jamais écrit** dans `.git/noa/config`). Quand le distant pointe vers un noa-server :

```bash
noa remote add origin http://noa.example.com:3016/git/noa
noa push origin master
```

Le push passe par receive-pack et exige une identité authentifiée (le token fait office de mot de passe ; le rôle doit autoriser l'écriture). Notez que `noa push` publie **l'instantané courant de l'espace de travail** (sérialisé côté client en commit git `[noa export]`) — après vos modifications, exécutez d'abord `noa snapshot create` puis poussez ; pousser directement des changements non instantanés publie un instantané périmé.

## Pull natif depuis un noa-server

Les dépôts enregistrés sur noa-server avec `origin = manual` n'ont pas de miroir git : `clone` /
`pull` / `push` (qui passent tous par un sous-processus git) ne peuvent pas les atteindre. Un
distant ajouté avec `--noa` s'adresse à l'API de lecture du serveur (`/api/v1/refs`, `/snapshots`,
`/tree/{hash}`, `/blob/{hash}`) :

```bash
noa remote add rsoc http://noa.example.com:3016/hed-rsoc-platform/master --noa
NOA_SERVER_TOKEN=<bearer> noa pull -r rsoc
NOA_SERVER_TOKEN=<bearer> noa fetch -r rsoc   # liste toutes les refs connues du serveur
```

- L'URL est `<server base>/<repo>/<branch>` : le premier segment est le dépôt, le reste est la
  branche (les branches peuvent contenir `/`).
- `pull` sélectionne la ref `<repo>/<branch>`, puis `mirror/<repo>/<branch>` si elle n'existe pas ;
  il parcourt la liste globale des instantanés page par page jusqu'à trouver celui visé, récupère
  chaque tree et blob dans le magasin d'objets local (hachage vérifié), écrit les fichiers sous
  l'espace de travail, et avance la ref `HEAD` ainsi que la tête de l'espace de travail `default`
  jusqu'à cet instantané.
- Le jeton bearer est lu depuis `NOA_SERVER_TOKEN` (repli `NOA_API_TOKEN`) et n'est jamais
  persisté dans `.noa/config`.
- Seuls les fichiers présents dans l'instantané sont écrits ; ceux déjà sur le disque et absents de
  l'instantané restent intacts (c'est une matérialisation, pas un checkout propre), et un lien
  symbolique déjà présent sur un chemin n'est ni suivi ni supprimé — l'entrée en conflit est refusée.
- Un pull refusé n'écrit **aucun fichier de l'espace de travail** : chaque chemin est validé avant la
  première écriture (une entrée qui atterrirait hors de l'espace de travail ou dans `.noa/` ou
  `.git/` à n'importe quelle profondeur, ou qui contient un composant `.`/`..`, est refusée) et un
  échec en cours de route restaure tout ce que le pull a touché. Il a pu déjà initialiser `.noa/`
  et stocker les objets récupérés.
- Une ref pointant sur le sentinelle `noa_empty` saute le scan des instantanés et ne matérialise
  rien ; les deux têtes sont fixées à la sentinelle.
- `push` n'est pas disponible sur cette voie ; les dépôts miroirs continuent de fonctionner via
  leur distant git.

- Les noms de ref sont comparés en entier. Une ref inhabituelle (caractères de contrôle, segment vide ou
  `.`/`..`) est ignorée avec un avertissement au lieu de casser la liste ; la ref effectivement sélectionnée
  est validée strictement.
- Le travail est borné : 256 niveaux d'imbrication, 2^20 entrées vivantes, 256 Mio d'expansion comptée
  (octets des entrées + chaînes d'ancêtres portées par la frontière), 2^18 blobs et 8 Gio d'octets de blobs
  par pull. Au-delà, l'échec est immédiat plutôt que d'épuiser la mémoire.
- Les fichiers écrasés sont **déplacés** dans `.noa/pull-tmp/` le temps du pull puis supprimés en cas de
  succès ; un pull échoué les renomme à leur place. Les restes d'une exécution interrompue sont balayés au
  début du pull suivant, ce répertoire est donc normalement vide.
- L'enregistrement d'instantané est refusé si son author, message, workspace ou parents contient le bearer
  (il serait sinon stocké localement et affiché par `noa log`).

## verify et le registre

`noa verify` est l'écrivain CLI du registre de vérification : les enregistrements sont ajoutés, selon le schema `verify.run/1`, au journal d'agent de l'espace de travail courant (JSONL, ajout seul). Un enregistrement peut porter une liaison `hardware=<hw-id>` (de pair avec l'audit par registre matériel côté espace de travail).

> Le registre faisant autorité est côté fichiers (`/mnt/work/verify-ledger/`) ; l'écriture CLI est une double écriture fail-open — laisser l'écrivain ouvert sans vérification de chaîne est une décision de conception ; la vérification de la chaîne incombe au lecteur.
