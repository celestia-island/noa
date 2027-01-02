# Despliegue

Forma de despliegue de noa-server: binario único + base redb única + unidad de systemd. Las instancias de producción las supervisa malkuth.

## El trío de despliegue

1. **Artefactos**: el producto de `cargo build --release --locked --bin noa-server` se copia a la ruta de despliegue
   (reemplazo atómico: primero se escribe `<bin>.new` y luego se renombra), con verificación sha256 en ambos lados;
2. **Reintentos de health**: tras el arranque se sondea `/api/v1/*` (401 = proceso vivo y autenticación funcionando);
3. **Rollback**: se conserva la ruta del artefacto de la versión anterior, `mv` de vuelta + reinicio.

## Variables de entorno (configuración de arranque clase A → archivo env 0600)

| Variable | Descripción |
|---|---|
| `NOA_API_TOKEN` | token admin de arranque; **vacío / solo espacios en blanco = rechazo del arranque** |
| `NOA_MIRROR_ENABLED` | interruptor de la planificación del espejo |
| `NOA_MIRROR_INTERVAL_SECS` | intervalo entre olas (900 por defecto) |
| `NOA_MIRROR_SCRATCH_DIR` | raíz del scratch (p. ej. `/var/lib/noa/mirror-cache`) |
| `NOA_MIRROR_GH_TOKEN` | credenciales de escritura de GitHub para el reflujo / canary (nombre por defecto de token_env) |
| `NOA_MIRROR_GH_TOKEN_ENV` | nombre de la variable de entorno que sustituye a las credenciales (por defecto, la anterior) |
| `AUTH_RELAY_ISSUER` | **Puerta de inicio de sesión (relay).** El sitio de inicio de sesión central (la fuente de retransmisión de la familia). Definir cualquier `AUTH_RELAY_*` cambia la consola de la tarjeta de token a la tarjeta de inicio de sesión central.
| `AUTH_RELAY_CLIENT_ID` | el id de cliente de esta instancia registrado en la fuente |
| `AUTH_RELAY_CLIENT_SECRET` | opcional; ausente = cliente público (PKCE es entonces la única prueba) |
| `AUTH_RELAY_REDIRECT_URL` | la página de aterrizaje de la consola a la que la fuente devuelve el navegador; su ruta debe terminar en `/callback` (la consola de noa escucha en `/oauth/callback`) |
| `AUTH_RELAY_AUTHORIZE_URL` / `_TOKEN_URL` / `_USERINFO_URL` | **obligatorios**: noa no realiza descubrimiento OIDC — los puntos de entrada authorize y token deben darse explícitamente, o el servidor se niega a arrancar |
| `AUTH_RELAY_SCOPES` | separados por espacios, por defecto `openid profile email` |
| `AUTH_RELAY_RETURN_PARAM` | por defecto `return_to` |
| `AUTH_RELAY_RETURN_ORIGINS` | orígenes exactos separados por comas a los que puede apuntar la dirección de retorno; nunca vacío |
| `NOA_AUTH_RELAY_DEFAULT_ROLE` | rol que toma una identidad relay NUEVA cuando la tabla de usuarios no está vacía (`admin`\|`operator`\|`reader`, por defecto `reader`); el primer usuario relay de una tabla vacía arranca como `admin` |

Las credenciales solo van al plano de despliegue (env 0600 / systemd LoadCredential), jamás a la base de datos, al árbol de git ni a la documentación.

## Puerta de inicio de sesión (relay / token)

La puerta de inicio de sesión de la consola tiene dos formas, y el **servidor** decide cuál, publicando el `LoginPolicy` de kirino en `GET /api/auth/methods` (sin autenticación — el navegador debe conocer la puerta antes de tener una credencial):

- **token** (ningún `AUTH_RELAY_*` definido): la tarjeta de conexión propia de la consola — dirección del servidor + un token emitido por un administrador (`users.create`). El documento es `local` con un canal de contraseña.
- **relay** (`AUTH_RELAY_*` definido): la tarjeta de inicio de sesión central de la familia — UNA fila «Celestia» en el `HkLoginFlow` de hikari, exactamente la tarjeta de a.celestia.world y de las demás consolas retransmitidas. El documento es `relay` (`password: false`, sin métodos, `relay: { entry, return_param }`).

El recorrido del navegador en relay: el clic envía el navegador a la entrada propia del servidor `GET /api/auth/relay/begin?return_to=<ruta de la consola>` (solo rutas del mismo origen), que estaciona un `state` de un solo uso + un verificador PKCE S256 + un nonce en el servidor, vincula el intento a este navegador mediante la cookie HttpOnly `noa_oauth_flow`, y redirige al punto de entrada authorize del sitio central. El sitio central devuelve el navegador a la ruta SPA de aterrizaje de la consola `GET /oauth/callback?code=…&state=…` (`AUTH_RELAY_REDIRECT_URL`; la puerta de entrada estática la responde con el bundle). Esa página llama a la cara API `GET /api/auth/relay/callback` (la cookie de vínculo viaja con ella), que gasta el state, verifica el vínculo, intercambia el código y lee la identidad — todo es el núcleo de protocolo de kirino, nada escrito a mano — la mapea a una fila de usuario con clave en la parte local del correo avalado por el relay, y responde con un token de registro emitido y la ruta de aterrizaje.

- Las tres rutas viven FUERA de la capa bearer, junto a `/api/health`; cualquier otra ruta mantiene el muro bearer. `/api/health` informa la postura como `"auth": "relay" | "token"`.
- **Roles**: la primera identidad relay de una tabla de usuarios VACÍA arranca como `admin`; cada una posterior toma `NOA_AUTH_RELAY_DEFAULT_ROLE` (por defecto `reader`). Una fila existente conserva su rol entre re-inicios de sesión (el token rota). `NOA_API_TOKEN` sigue siendo la credencial de máquina.
- Una configuración relay INCOMPLETA es un error de arranque que nombra la variable — nunca un retroceso silencioso a la tarjeta de token.
- La puerta de entrada estática debe servir `/oauth/callback` con el bundle de la consola (el fallback SPA del vhost nginx ya lo hace) y retransmitir `/api/` a noa-server; la cookie de vínculo necesita `X-Forwarded-Proto: https` desde el proxy para llevar `Secure`.

## Content-Security-Policy

La consola incluye una línea base CSP como `<meta http-equiv>` en su esqueleto (`packages/webui/index.html`, fijada por `src/csp.test.ts`):

```
default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'
```

- La consola es **solo de mismo origen** (sus propios `/assets`, `/api` para REST y el WebSocket, el favicon), así que cada directiva es `'self'`; el build no tiene bloques script/style inline, de ahí un `script-src` estricto.
- `style-src` conserva `'unsafe-inline'` para las tres muestras de etiqueta que fijan un atributo `style` desde el script (`LabelCreateForm`, `LabelsView`, `MrLabels`); es el único token `unsafe-` de la política.
- `connect-src 'self'` cubre la marcación WebSocket de mismo origen (CSP3 casa el origen self con esquema elevado para `ws:`/`wss:`).

**La mitad de cabecera (despliegue).** Una etiqueta meta no puede llevar `frame-ancestors` (e ignora `report-uri`/`sandbox`), así que el reverse proxy ante la consola añade la cabecera completa — la meta queda como línea base para todo despliegue que la olvide. Vhost nginx del daemon (la `location /` que sirve el bundle estático):

```nginx
# dentro del bloque server que sirve la consola, solo en la location estática (la location proxy_pass /api/ es la respuesta del propio servidor y no necesita CSP):
add_header Content-Security-Policy "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'" always;
add_header X-Content-Type-Options "nosniff" always;
add_header Referrer-Policy "strict-origin-when-cross-origin" always;
```

`nginx -t && nginx -s reload`; luego en un navegador en `https://noa.celestia.world/`: la tarjeta de inicio de sesión se renderiza con estilo, la consola de DevTools no muestra ningún "Refused to …", iniciar sesión aterriza en el panel (el WebSocket RPC negoció — `connect-src` pasado) y el documento no se enmarca por nada (`frame-ancestors`). Retroceso: quitar las dos líneas `add_header` y recargar; la base meta sigue en el bundle.

## Unidad de systemd

```ini
[Service]
EnvironmentFile=/etc/noa/noa-server.env
ExecStart=/usr/local/bin/noa-server --host 0.0.0.0 --port 3016
Restart=on-failure
```

- Escucha en `0.0.0.0` (convención de los nodos de la familia: bearer en todas las rutas + aplicación del rol de escritura, superficie expuesta segura);
- Tras cambiar el env: `systemctl daemon-reload && systemctl restart`; verificar que
  `tr '\0' '\n' < /proc/$MAINPID/environ` contiene las claves nuevas;
- Las instancias de producción las supervisa malkuth (pasar por la exclusividad de claim antes de tocar la ruta de despliegue).

## Puertos y dominios

La asignación de puertos está en el registro del workspace (`_ledger/ports-and-domains.md`); la instancia de producción va en el 3016 y nginx, de puerta frontal, termina ahí el TLS.

## Instancias múltiples

redb es una base de archivo único — una instancia, un archivo de base. Varias instancias = varios directorios y varios puertos (como el modo de doble instancia de `chest-demo` y el chest de producción); el transporte de configuración entre instancias va por RPC import / export, sin copiar archivos de configuración.

## Copia de seguridad y restauración

Todo el estado del servidor = el archivo redb + el directorio scratch + el env (las
credenciales quedan **excluidas deliberadamente** — restaurar credenciales es
reprovisionar, nunca copiar).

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

La restauración verifica primero el sha256 de todos los artefactos (una copia a medio
corromper no escribe ni un archivo); un scratch existente se conserva (puede ir por
delante — la siguiente ola concilia). **El criterio de aceptación es el simulacro**:
exportar → restaurar en otra máquina → servir → conciliar. Se recomienda un timer de
systemd para exportaciones periódicas.

## Verificación tras el despliegue

```bash
# Auth and readiness
curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:3016/api/v1/prs   # expect 401
# Mirror wave
curl -X POST -H "Authorization: Bearer $T" -H "Content-Type: application/json" \
  -d '{"job":"noa"}' http://127.0.0.1:3016/api/v1/mirror/run               # expect 202
```

Detalles del espejo y semántica del reflujo: ver [Espejo y reflujo](../guide/mirror.md).