# النشر

شكل نشر noa-server: ثنائي واحد + قاعدة بيانات redb واحدة + وحدة systemd واحدة.
النسخ الإنتاجية يشرف عليها malkuth.

## ثالوث النشر

1. **الملف الناتج**: انسخ مخرجات `cargo build --release --locked --bin noa-server`
   إلى مسار النشر (استبدال ذري: اكتب `<bin>.new` ثم rename)، مع التحقق من sha256 على
   الجانبين؛
2. **إعادة محاولة health**: استطلع `/api/v1/*` بعد الإقلاع (401 = العملية حية
   والمصادقة تعمل)؛
3. **التراجع**: احتفظ بمسار الإصدار السابق؛ `mv` للرجوع + إعادة تشغيل.

## متغيرات البيئة (إعدادات الإقلاع الفئة A → ملف env بصلاحيات 0600)

| المتغير | الوصف |
|---|---|
| `NOA_API_TOKEN` | توكن المشرف التمهيدي؛ **القيمة الفارغة ترفض الإقلاع** |
| `NOA_MIRROR_ENABLED` | مفتاح مجدول المرآة |
| `NOA_MIRROR_INTERVAL_SECS` | فاصل الموجات (الافتراضي 900) |
| `NOA_MIRROR_SCRATCH_DIR` | جذر scratch (مثل `/var/lib/noa/mirror-cache`) |
| `NOA_MIRROR_GH_TOKEN` | بيانات كتابة GitHub للـ back-flow / canary (اسم token_env الافتراضي) |
| `NOA_MIRROR_GH_TOKEN_ENV` | يغيّر اسم متغير البيانات (الافتراضي هو السطر أعلاه) |
| `AUTH_RELAY_ISSUER` | **باب تسجيل الدخول (relay).** موقع تسجيل الدخول المركزي (مصدر الترحيل للعائلة). تعيين أي `AUTH_RELAY_*` يحوّل وحدة التحكم من بطاقة الرمز إلى بطاقة تسجيل الدخول المركزي.
| `AUTH_RELAY_CLIENT_ID` | معرّف العميل المسجّل لهذه النسخة لدى المصدر |
| `AUTH_RELAY_CLIENT_SECRET` | اختياري؛ الغياب = عميل عام (وعندها يكون PKCE هو الدليل الوحيد) |
| `AUTH_RELAY_REDIRECT_URL` | صفحة هبوط وحدة التحكم التي يعيد إليها المصدر المتصفح؛ يجب أن ينتهي مسارها بـ `/callback` (وحدة تحكم noa تستمع على `/oauth/callback`) |
| `AUTH_RELAY_AUTHORIZE_URL` / `_TOKEN_URL` / `_USERINFO_URL` | **مطلوبة**: لا يجري noa أي اكتشاف OIDC — يجب إعطاء نقطتَي authorize وtoken صراحةً، وإلا رفض الخادم الإقلاع |
| `AUTH_RELAY_SCOPES` | مفصولة بمسافات، الافتراضي `openid profile email` |
| `AUTH_RELAY_RETURN_PARAM` | الافتراضي `return_to` |
| `AUTH_RELAY_RETURN_ORIGINS` | مصادر دقيقة مفصولة بفواصل يمكن لعنوان العودة أن يشير إليها؛ لا تترك فارغة أبدًا |
| `NOA_AUTH_RELAY_DEFAULT_ROLE` | الدور الذي يحصل عليه هوية relay **جديدة** عندما يكون جدول المستخدمين غير فارغ (`admin`\|`operator`\|`reader`، الافتراضي `reader`)؛ أول مستخدم relay على جدول فارغ يُقَاد كـ `admin` |

بيانات الاعتماد تعيش فقط في مستوى النشر (env 0600 / systemd LoadCredential) —
أبداً في قاعدة بيانات أو شجرة git أو مستند.

## باب تسجيل الدخول (relay / token)

لباب تسجيل الدخول في وحدة التحكم شكلان، و**الخادم** هو من يقرر أيهما عبر نشر `LoginPolicy` الخاص بـ kirino على `GET /api/auth/methods` (بدون مصادقة — على المتصفح أن يعرف الباب قبل أن يحمل بيانات اعتماد):

- **token** (لم يُضبط أي `AUTH_RELAY_*`): بطاقة الاتصال الخاصة بوحدة التحكم — عنوان الخادم + رمز أصدره مسؤول (`users.create`). المستند `local` مع قناة كلمة مرور.
- **relay** (`AUTH_RELAY_*` مضبوط): بطاقة تسجيل الدخول المركزي للعائلة — صف «Celestia» واحد على `HkLoginFlow` من hikari، تمامًا كبطاقة a.celestia.world وبقية وحدات التحكم المُرحَّلة. المستند `relay` (`password: false`، بلا methods، `relay: { entry, return_param }`).

مسار المتصفح في relay: النقر يرسل المتصفح إلى مدخل الخادم نفسه `GET /api/auth/relay/begin?return_to=<مسار وحدة التحكم>` (مسارات نفس الأصل فقط)، حيث يركّن الخادم `state` لمرة واحدة + مُتحقِّق PKCE S256 + nonce، ويربط المحاولة بهذا المتصفح عبر cookie HttpOnly `noa_oauth_flow`، ويعيد التوجيه إلى نقطة authorize في الموقع المركزي. يعيد الموقع المركزي المتصفح إلى مسار الهبوط SPA في وحدة التحكم `GET /oauth/callback?code=…&state=…` (`AUTH_RELAY_REDIRECT_URL`؛ الباب الأمامي الثابت يجيب عليه بالحُزمة). تستدعي تلك الصفحة وجهة API `GET /api/auth/relay/callback` (cookie الربط يرافقها)، التي تُنفق state وتتحقق من الربط وتستبدل الرمز وتقرأ الهوية — كل ذلك نواة بروتوكول kirino، لا شيء مكتوب يدويًا — ثم تعرضها على صف مستخدم مفتاحه الجزء المحلي من البريد الذي كفله relay، وتجيب برمز سجل صادر ومسار الهبوط.

- المسارات الثلاثة تعيش خارج طبقة bearer بجوار `/api/health`؛ وكل مسار آخر يحتفظ بجدار bearer. يُبلِّغ `/api/health` عن الوضع باعتباره `"auth": "relay" | "token"`.
- **الأدوار**: أول هوية relay على جدول مستخدمين فارغ تُقاد كـ `admin`؛ وكل هوية لاحقة تأخذ `NOA_AUTH_RELAY_DEFAULT_ROLE` (الافتراضي `reader`). الصف الموجود يحتفظ بدوره عبر إعادة تسجيل الدخول (يدور الرمز). يبقى `NOA_API_TOKEN` بيانات اعتماد الآلة.
- تكوين relay **غير المكتمل** خطأ إقلاع يسمّي المتغير — لا تراجع صامت إلى بطاقة الرمز أبدًا.
- على الباب الأمامي الثابت أن يخدم `/oauth/callback` بحُزمة وحدة التحكم (fallback SPA في vhost nginx يفعل ذلك بالفعل) وأن يمرّر `/api/` إلى noa-server؛ وتحتاج cookie الربط إلى `X-Forwarded-Proto: https` من الوكيل لتحمل `Secure`.

## Content-Security-Policy

تُشحن وحدة التحكم خط CSP أساسي كوسم `<meta http-equiv>` في هيكلها (`packages/webui/index.html`، يثبته `src/csp.test.ts`):

```
default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'
```

- وحدة التحكم **من نفس الأصل فقط** (موجوداتها `/assets`، و`/api` لـ REST وWebSocket، والأيقونة)، فكل توجيه هو `'self'`؛ ولا يحوي البناء أي كتلة script/style مضمّنة، لذا `script-src` صارم.
- يحتفظ `style-src` بـ `'unsafe-inline'` من أجل ثلاث عيّنات تسمية تضبط سمة `style` من السكربت (`LabelCreateForm`، `LabelsView`، `MrLabels`)؛ وهي وحدها الرمز `unsafe-` في السياسة.
- يغطي `connect-src 'self'` اتصال WebSocket من نفس الأصل (CSP3 يطابق أصل self بعد ترقية المخطط لـ `ws:`/`wss:`).

**نصف الترويسة (النشر).** وسم meta لا يستطيع حمل `frame-ancestors` (ويتجاهل `report-uri`/`sandbox`)، لذا يضيف الوكيل العكسي أمام وحدة التحكم الترويسة الكاملة — ويبقى الـ meta خط الأساس لأي نشر نسيها. vhost nginx على daemon (الـ `location /` التي تقدم الحزمة الثابتة):

```nginx
# داخل كتلة server التي تقدم وحدة التحكم، في الموقع الثابت فقط (موقع proxy_pass الخاص بـ /api/ هو رد الخادم نفسه ولا يحتاج CSP):
add_header Content-Security-Policy "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'" always;
add_header X-Content-Type-Options "nosniff" always;
add_header Referrer-Policy "strict-origin-when-cross-origin" always;
```

`nginx -t && nginx -s reload`؛ ثم في المتصفح على `https://noa.celestia.world/`: تُرسم بطاقة الدخول بأنماطها، ولا يظهر في DevTools أي "Refused to …"، ويؤدي الدخول إلى لوحة التحكم (نجح ترقية WebSocket لـ RPC — اجتاز `connect-src`)، ولا يُؤطَّر المستند بأي شيء (`frame-ancestors`). التراجع: احذف سطري `add_header` وأعد التحميل؛ يبقى أساس الـ meta في الحزمة.

## وحدة systemd

```ini
[Service]
EnvironmentFile=/etc/noa/noa-server.env
ExecStart=/usr/local/bin/noa-server --host 0.0.0.0 --port 3016
Restart=on-failure
```

- الاستماع على `0.0.0.0` (عادة عقد العائلة: bearer على كل المسارات + إنفاذ دور
  الكتابة يبقي التعرض آمناً)؛
- بعد تغيير env: `systemctl daemon-reload && systemctl restart`؛ تحقق عبر
  `tr '\0' '\n' < /proc/$MAINPID/environ`؛
- النسخ الإنتاجية بإشراف malkuth (ادفع مطالبة النشر الحصرية قبل لمس مسارات النشر).

## المنافذ والنطاقات

تخصيص المنافذ في دفتر مساحة العمل (`_ledger/ports-and-domains.md`)؛ الإنتاج
على 3016 مع nginx أمامياً منهي TLS.

## عدة نسخ

redb مكتبة ملف واحد — مثيل واحد يملك ملف قاعدة بيانات واحد. عدة نسخ = عدة
مجلدات ومنافذ (مثل وضع النسختين `chest-demo` + chest الإنتاجي)؛ نقل الإعدادات
بين النسخ عبر RPC import / export، أبداً بنسخ ملفات الإعداد.

## النسخ الاحتياطي والاستعادة

حالة الخادم بأكملها = ملف redb + مجلد scratch + env (بيانات الاعتماد **مستبعدة عمدًا** — استعادة بيانات الاعتماد هي إعادة تجهيز وليست نسخًا أبدًا).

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

تتحقق الاستعادة أولًا من sha256 لكل ناتج (النسخة نصف التالفة لا تكتب شيئًا)؛ ويُحتفظ بالـ scratch الموجود (قد يكون متقدمًا — الموجة التالية تطابقه). **بوابة القبول هي التمرين**: تصدير → استعادة على آلة أخرى → تشغيل الخدمة → مطابقة. يُنصح بمؤقّت systemd للتصدير الدوري.

## التحقق بعد النشر

```bash
# Auth and readiness
curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:3016/api/v1/prs   # expect 401
# Mirror wave
curl -X POST -H "Authorization: Bearer $T" -H "Content-Type: application/json" \
  -d '{"job":"noa"}' http://127.0.0.1:3016/api/v1/mirror/run               # expect 202
```

تفاصيل المرآة ودلالات الـ back-flow في
[المرآة والـ back-flow](../guide/mirror.md).