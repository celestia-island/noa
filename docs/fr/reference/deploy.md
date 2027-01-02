# Déploiement

Forme de déploiement de noa-server : binaire unique + base redb unique + unité systemd. Les instances de production sont supervisées par malkuth.

## Le trio de déploiement

1. **Artefacts** : le produit de `cargo build --release --locked --bin noa-server` est copié vers le chemin de déploiement
   (remplacement atomique : écrire d'abord `<bin>.new` puis renommer), avec vérification sha256 des deux côtés ;
2. **Nouvelles tentatives health** : après le démarrage, sondage de `/api/v1/*` (401 = processus vivant et authentification fonctionnelle) ;
3. **Retour arrière** : conserver le chemin de l'artefact de la version précédente, `mv` de retour + redémarrage.

## Variables d'environnement (configuration d'amorçage de classe A → fichier env 0600)

| Variable | Description |
|---|---|
| `NOA_API_TOKEN` | token admin d'amorçage ; **vide / ne contenant que des espaces = refus de démarrage** |
| `NOA_MIRROR_ENABLED` | interrupteur de planification du miroir |
| `NOA_MIRROR_INTERVAL_SECS` | intervalle entre vagues (900 par défaut) |
| `NOA_MIRROR_SCRATCH_DIR` | racine du scratch (ex. `/var/lib/noa/mirror-cache`) |
| `NOA_MIRROR_GH_TOKEN` | identifiants d'écriture GitHub du reflux / canary (nom par défaut de token_env) |
| `NOA_MIRROR_GH_TOKEN_ENV` | nom de la variable d'environnement qui remplace les identifiants (par défaut : la précédente) |
| `AUTH_RELAY_ISSUER` | **Porte de connexion (relay).** Le site de connexion central (la source relais de la famille). Définir un `AUTH_RELAY_*` fait passer la console de la carte à jeton à la carte de connexion centrale.
| `AUTH_RELAY_CLIENT_ID` | l'id client de cette instance auprès de la source |
| `AUTH_RELAY_CLIENT_SECRET` | facultatif ; absent = client public (PKCE est alors la seule preuve) |
| `AUTH_RELAY_REDIRECT_URL` | la page d'arrivée de la console où la source renvoie le navigateur ; son chemin doit finir par `/callback` (la console noa écoute sur `/oauth/callback`) |
| `AUTH_RELAY_AUTHORIZE_URL` / `_TOKEN_URL` / `_USERINFO_URL` | **requis** : noa n'effectue aucune découverte OIDC — les points de terminaison authorize et token doivent être donnés explicitement, sinon le serveur refuse de démarrer |
| `AUTH_RELAY_SCOPES` | séparés par des espaces, par défaut `openid profile email` |
| `AUTH_RELAY_RETURN_PARAM` | par défaut `return_to` |
| `AUTH_RELAY_RETURN_ORIGINS` | origines exactes séparées par des virgules vers lesquelles l'adresse de retour peut pointer ; jamais vide |
| `NOA_AUTH_RELAY_DEFAULT_ROLE` | rôle d'une NOUVELLE identité relay une fois la table d'utilisateurs non vide (`admin`\|`operator`\|`reader`, par défaut `reader`) ; le premier utilisateur relay d'une table vide démarre en `admin` |

Les identifiants ne vont que sur le plan de déploiement (env 0600 / systemd LoadCredential), jamais dans la base, l'arbre git ou la documentation.

## Porte de connexion (relay / token)

La porte de connexion de la console a deux formes, et c'est le **serveur** qui décide laquelle, en publiant le `LoginPolicy` de kirino sur `GET /api/auth/methods` (sans authentification — le navigateur doit connaître la porte avant de détenir un identifiant) :

- **token** (aucun `AUTH_RELAY_*` défini) : la carte de connexion propre à la console — adresse du serveur + un jeton émis par un administrateur (`users.create`). Le document est `local` avec un canal par mot de passe.
- **relay** (`AUTH_RELAY_*` défini) : la carte de connexion centrale de la famille — UNE ligne « Celestia » sur le `HkLoginFlow` de hikari, exactement la carte de a.celestia.world et des autres consoles relayées. Le document est `relay` (`password: false`, aucune méthode, `relay: { entry, return_param }`).

Le trajet navigateur du relay : le clic envoie le navigateur sur l'entrée propre du serveur `GET /api/auth/relay/begin?return_to=<chemin de la console>` (chemins de même origine uniquement), qui parke un `state` à usage unique + un vérificateur PKCE S256 + un nonce côté serveur, lie la tentative à ce navigateur via le cookie HttpOnly `noa_oauth_flow`, et redirige vers le point de terminaison authorize du site central. Le site central renvoie le navigateur sur la route SPA d'arrivée de la console `GET /oauth/callback?code=…&state=…` (`AUTH_RELAY_REDIRECT_URL` ; la porte d'entrée statique y répond par le bundle). Cette page appelle la face API `GET /api/auth/relay/callback` (le cookie de liaison voyage avec), qui dépense le state, vérifie la liaison, échange le code et lit l'identité — tout cela est le cœur de protocole de kirino, rien d'écrit à la main — la mappe sur une ligne utilisateur clé par la partie locale de l'e-mail garanti par le relay, et répond avec un jeton de registre émis et le chemin d'arrivée.

- Les trois routes vivent HORS de la couche bearer, à côté de `/api/health` ; toute autre route garde le mur bearer. `/api/health` rapporte la posture comme `"auth": "relay" | "token"`.
- **Rôles** : la première identité relay d'une table d'utilisateurs VIDE démarre en `admin` ; chacune ensuite prend `NOA_AUTH_RELAY_DEFAULT_ROLE` (par défaut `reader`). Une ligne existante garde son rôle entre reconnexions (le jeton tourne). `NOA_API_TOKEN` reste l'identifiant machine.
- Une configuration relay INCOMPLÈTE est une erreur de démarrage nommant la variable — jamais un repli silencieux vers la carte à jeton.
- La porte d'entrée statique doit servir `/oauth/callback` avec le bundle de la console (le repli SPA du vhost nginx le fait déjà) et proxyser `/api/` vers noa-server ; le cookie de liaison a besoin de `X-Forwarded-Proto: https` depuis le proxy pour porter `Secure`.

## Content-Security-Policy

La console embarque une base CSP comme `<meta http-equiv>` dans son squelette (`packages/webui/index.html`, épinglée par `src/csp.test.ts`) :

```
default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'
```

- La console est **same-origin uniquement** (ses propres `/assets`, `/api` pour le REST et le WebSocket, le favicon), donc chaque directive est `'self'` ; le build ne contient aucun bloc script/style inline, d'où un `script-src` strict.
- `style-src` garde `'unsafe-inline'` pour les trois échantillons de libellé qui posent un attribut `style` depuis le script (`LabelCreateForm`, `LabelsView`, `MrLabels`) ; c'est le seul jeton `unsafe-` de la politique.
- `connect-src 'self'` couvre la connexion WebSocket same-origin (CSP3 apparie l'origine self à schéma surélevé pour `ws:`/`wss:`).

**La moitié en-tête (déploiement).** Une balise meta ne peut pas porter `frame-ancestors` (et ignore `report-uri`/`sandbox`), donc le reverse proxy devant la console ajoute l'en-tête complet — la meta reste la base pour tout déploiement qui l'oublie. Vhost nginx du daemon (la `location /` qui sert le bundle statique) :

```nginx
# dans le bloc server qui sert la console, sur la location statique uniquement (la location proxy_pass /api/ est la réponse du serveur lui-même, sans CSP) :
add_header Content-Security-Policy "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'" always;
add_header X-Content-Type-Options "nosniff" always;
add_header Referrer-Policy "strict-origin-when-cross-origin" always;
```

`nginx -t && nginx -s reload` ; puis dans un navigateur sur `https://noa.celestia.world/` : la carte de connexion s'affiche stylée, la console DevTools ne montre aucun "Refused to …", la connexion mène au tableau de bord (le WebSocket RPC a négocié — `connect-src` passé), et le document n'est encadré par rien (`frame-ancestors`). Retour arrière : retirer les deux lignes `add_header` et recharger ; la base meta reste dans le bundle.

## Unité systemd

```ini
[Service]
EnvironmentFile=/etc/noa/noa-server.env
ExecStart=/usr/local/bin/noa-server --host 0.0.0.0 --port 3016
Restart=on-failure
```

- Écoute sur `0.0.0.0` (convention des nœuds de la famille : bearer sur toutes les routes + application du rôle en écriture, surface exposée sûre) ;
- Après modification de l'env : `systemctl daemon-reload && systemctl restart` ; vérifier que
  `tr '\0' '\n' < /proc/$MAINPID/environ` contient les nouvelles clés ;
- Les instances de production sont supervisées par malkuth (passer par l'exclusivité de claim avant de modifier le chemin de déploiement).

## Ports et domaines

L'attribution des ports se lit dans le registre du workspace (`_ledger/ports-and-domains.md`) ; l'instance de production est sur 3016, et nginx, en façade, y assure la terminaison TLS.

## Instances multiples

redb est une base à fichier unique — une instance, un fichier de base. Plusieurs instances = plusieurs répertoires et plusieurs ports (comme le mode double instance de `chest-demo` et du chest de production) ; le transport de configuration entre instances passe par RPC import / export, sans copie de fichiers de configuration.

## Sauvegarde et restauration

Tout l'état du serveur = le fichier redb + le répertoire scratch + l'env (les identifiants
sont **délibérément exclus** — restaurer des identifiants, c'est reconfigurer, jamais
copier).

```bash
# export (admin; live is fine — the write lock makes the copy consistent)
curl -X POST -H "Authorization: Bearer $ADMIN" -H "Content-Type: application/json" \
  -d '{"out": "/srv/noa-backup/nightly"}' \
  http://127.0.0.1:3016/api/v1/admin/export

# artifacts: noa.redb (consistent snapshot) + {job}.bundle (cloneable per-repo
# file) + manifest.json (sha256)

# restore (offline — restore before the database ever opens)
noa-server --db-path /new/noa.redb --import-state /srv/noa-backup/nightly --port 3016
```

La restauration vérifie d'abord le sha256 de chaque artefact (une sauvegarde à moitié
corrompue n'écrit rien) ; un scratch existant est conservé (il peut être en avance — la
vague suivante réconcilie). **Le critère d'acceptation, c'est l'exercice** : export →
restauration sur une autre machine → service → réconciliation. Un timer systemd pour des
exports planifiés est recommandé.

## Vérifications après déploiement

```bash
# Auth and readiness
curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:3016/api/v1/prs   # expect 401
# Mirror wave
curl -X POST -H "Authorization: Bearer $T" -H "Content-Type: application/json" \
  -d '{"job":"noa"}' http://127.0.0.1:3016/api/v1/mirror/run               # expect 202
```

Détails du miroir et sémantique du reflux : voir [Miroir et reflux](../guide/mirror.md).