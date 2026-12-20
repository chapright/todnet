// Compact localization and state/data formatting helpers.

const en = {
  'nav.vpn': 'VPN',
  'nav.locations': 'Locations',
  'nav.settings': 'Settings',
  'nav.logs': 'Logs',
  'state.disconnected': 'Disconnected',
  'state.connecting': 'Connecting…',
  'state.connected': 'Protected',
  'state.disconnecting': 'Disconnecting…',
  'state.error': 'Connection failed',
  'state.blocked': 'Kill switch blocking traffic',
  'hint.disconnected': 'Ready to protect your connection.',
  'hint.signedOut': 'Sign in with your Firefox account to connect.',
  'hint.connecting': 'Contacting {country}…',
  'hint.proxy': 'Browser and proxy-aware apps routed securely.',
  'hint.tun': 'All device traffic encrypted through TUN.',
  'hint.verifying': 'Verifying exit IP…',
  'cta.connect': 'Connect',
  'cta.cancel': 'Cancel',
  'cta.disconnect': 'Disconnect',
  'cta.retry': 'Try again',
  'cta.signin': 'Sign in',
  'loc.auto': 'Auto-select',
  'loc.fastest': 'Fastest available',
  'loc.change': 'Change',
  'loc.search': 'Search countries…',
  'loc.all': 'All',
  'loc.favs': 'Favorites',
  'loc.refresh': 'Refresh',
  'loc.empty': 'No locations available.',
  'loc.noMatch': 'No matching countries.',
  'mode.label': 'Protection mode',
  'mode.proxy': 'Browser & apps',
  'mode.tun': 'All apps (TUN)',
  'mode.admin': 'All-apps mode requires administrator rights.',
  'mode.elevate': 'Restart as Admin',
  'mode.next': 'Mode changed — reconnect to apply.',
  'mode.reconnect': 'Reconnect',
  'metrics.down': 'Download',
  'metrics.up': 'Upload',
  'metrics.quota': 'Allowance left',
  'metrics.total': '{val} total',
  'metrics.of': 'of {total}',
  'metrics.unknown': 'After connecting',
  'exit.failed': 'Exit verification timed out',
  'exit.failedText': 'Tunnel is connected, but public IP check failed.',
  'details.toggle': 'Session & route details',
  'details.protocol': 'Protocol',
  'details.server': 'Server',
  'details.dns': 'DNS',
  'details.mode': 'Mode',
  'details.kill': 'Kill switch',
  'details.route': 'Recent flow',
  'common.on': 'On',
  'common.off': 'Off',
  'common.copy': 'Copy',
  'common.copied': 'Copied',
  'common.close': 'Close',
  'common.offline': 'Background service unreachable',
  'common.offlineText': 'The local service stopped responding. Restart Todnet.',
  'common.trayTitle': 'Todnet stays active in tray',
  'common.trayText': 'Your tunnel stays on. Click the tray icon anytime to reopen.',
  'acct.title': 'Accounts',
  'acct.signin': 'Sign in with Firefox',
  'acct.create': 'Create account',
  'acct.forgot': 'Forgot password?',
  'acct.add': 'Add account',
  'acct.signout': 'Sign out',
  'acct.email': 'Email',
  'acct.password': 'Password',
  'acct.submit': 'Sign in',
  'acct.captchaTitle': 'Security check',
  'acct.captchaHint': 'Enter the characters shown in the image.',
  'acct.captchaSubmit': 'Continue',
  'acct.verifyTitle': 'Verify sign-in',
  'acct.verifyHint': 'Enter the 6-digit code sent to {email}.',
  'acct.verifyBrowser': 'Verified in browser? Continue',
  'acct.verifySubmit': 'Verify',
  'acct.subscribed': 'Mozilla VPN',
  'acct.exhausted': 'No allowance left',
  'set.sec.protection': 'Protection & startup',
  'set.sec.appearance': 'Appearance & language',
  'set.sec.advanced': 'Bypass & advanced',
  'set.preset': 'Protection preset',
  'set.preset.balanced': 'Balanced',
  'set.preset.strict': 'Strict',
  'set.preset.custom': 'Custom',
  'set.autoConnect': 'Connect on launch',
  'set.verifyExit': 'Verify exit IP',
  'set.killSwitch': 'Kill switch',
  'set.killSwitchSub': 'Block traffic if the tunnel drops.',
  'set.directFallback': 'Direct fallback',
  'set.directFallbackSub': 'Send refused traffic outside the VPN.',
  'set.killBlocked': 'Disabled while Kill switch is on.',
  'set.startup': 'Launch at Windows startup',
  'set.minimized': 'Start minimized to tray',
  'set.sysProxy': 'Set Windows system proxy',
  'set.theme': 'Theme',
  'set.theme.system': 'System',
  'set.theme.light': 'Light',
  'set.theme.dark': 'Dark',
  'set.lang': 'Language',
  'set.bypass': 'Bypass domains',
  'set.bypassPh': '*.example.com',
  'set.bypassApps': 'Bypass apps (outside the tunnel)',
  'set.bypassAppsHint': 'Listed apps connect directly, not through the VPN. The kill switch still blocks them when the tunnel drops. Helper processes of an app may need listing separately.',
  'set.chooseApps': 'Choose running apps…',
  'set.appSearch': 'Search apps…',
  'set.appsFailed': 'Could not list running apps',
  'set.addApp': 'Bypass {name}',
  'set.removeApp': 'Stop bypassing {name}',
  'set.add': 'Add',
  'set.transport': 'Transport',
  'set.socks': 'SOCKS5 port',
  'set.http': 'HTTP proxy port',
  'set.doh': 'Private DNS (DoH)',
  'set.saveLogs': 'Save logs to app.log',
  'set.verbose': 'Verbose logging',
  'set.diag': 'Copy diagnostics',
  'set.diagCopied': 'Diagnostics copied',
  'set.saved': 'Saved',
  'set.saveFailed': 'Could not save setting',
  'set.portLocked': 'Disconnect to change ports',
  'set.disconnect': 'Disconnect',
  'logs.filter': 'Filter logs…',
  'logs.all': 'All',
  'logs.follow': 'Follow',
  'logs.clear': 'Clear',
  'logs.empty': 'No log entries yet.',
  'logs.issueTitle': 'Issue detected',
  'logs.tunIssue': 'All-apps mode needs administrator rights.',
  'logs.quicIssue': 'HTTP/3 (QUIC) failed — try Transport: Auto or HTTP/2.',
  'logs.warnTitle': 'Warnings recorded',
  'logs.warnText': 'Recent warnings appeared. Copy diagnostics if connections fail.',
  'err.allowance': 'Monthly data allowance reached. Switch or top up account.',
  'err.tun': 'All-apps mode requires running Todnet as administrator.',
  'err.quic': 'Network blocked HTTP/3 (QUIC). Try switching Transport to Auto or HTTP/2.',
  'err.timeout': 'Server did not answer in time. Try another location.',
  'err.generic': 'Could not start the VPN tunnel.',
  'cmd.title': 'Quick commands',
  'cmd.ph': 'Type command or country…',
  'banner.blocked': 'Kill switch is blocking traffic. Reconnect or disconnect to clear it.',
  'banner.ipv6': 'IPv6 is not protected by TUN mode: IPv6 traffic may leave outside the tunnel.',
  'banner.settingsError': 'Your saved settings could not be read and defaults are in use: {error}',
  'common.cancel': 'Cancel',
  'win.views': 'Views',
  'win.commands': 'Commands',
  'win.minimize': 'Minimize',
  'win.maximize': 'Maximize',
  'win.restore': 'Restore',
  'win.close': 'Hide to tray',
  'acct.use': 'Use',
  'acct.active': 'Active',
  'acct.remove': 'Remove {email}',
  'acct.removeConfirm': 'Remove {email}?',
  'acct.removeConfirmText': 'The saved session for this account is deleted from this device.',
  'acct.signoutConfirm': 'Sign out?',
  'acct.signoutConfirmText': 'The tunnel closes. Your saved accounts stay on this device.',
  'acct.captchaAlt': 'Security-check image',
  'login.err.invalidCredentials': 'Incorrect email or password.',
  'login.err.locked': 'This Firefox account is locked.',
  'login.err.tooMany': 'Too many attempts. Wait a few minutes and try again.',
  'login.err.antiBot': 'The anti-bot check needs another image.',
  'err.required': 'Enter your email and password.',
  'err.invalidCode': 'Enter the 6-digit code.',
  'set.portInvalid': 'Enter valid, different ports (1–65535).',
  'set.bypassInvalid': 'Enter a valid domain, e.g. *.example.com.',
  'set.bypassDup': 'That domain is already bypassed.',
  'transport.auto': 'Auto',
  'logs.level': 'Level',
  'logs.jump': 'Jump to latest',
  'logs.cleared': 'Logs cleared from view',
  'logs.undo': 'Undo',
};

const fa = {
  'nav.vpn': 'VPN',
  'nav.locations': 'موقعیت‌ها',
  'nav.settings': 'تنظیمات',
  'nav.logs': 'گزارش‌ها',
  'state.disconnected': 'قطع',
  'state.connecting': 'در حال اتصال…',
  'state.connected': 'محافظت‌شده',
  'state.disconnecting': 'در حال قطع…',
  'state.error': 'اتصال ناموفق',
  'state.blocked': 'کلید اضطراری ترافیک را مسدود کرده',
  'hint.disconnected': 'آماده برای محافظت از اتصال شما.',
  'hint.signedOut': 'برای اتصال با حساب Firefox وارد شوید.',
  'hint.connecting': 'در حال تماس با {country}…',
  'hint.proxy': 'مرورگرها و برنامه‌های پراکسی از تونل عبور می‌کنند.',
  'hint.tun': 'تمام ترافیک دستگاه از TUN رمزنگاری می‌شود.',
  'hint.verifying': 'در حال بررسی IP خروجی…',
  'cta.connect': 'اتصال',
  'cta.cancel': 'لغو',
  'cta.disconnect': 'قطع اتصال',
  'cta.retry': 'تلاش مجدد',
  'cta.signin': 'ورود',
  'loc.auto': 'انتخاب خودکار',
  'loc.fastest': 'سریع‌ترین سرور',
  'loc.change': 'تغییر',
  'loc.search': 'جست‌وجوی کشور…',
  'loc.all': 'همه',
  'loc.favs': 'موردعلاقه‌ها',
  'loc.refresh': 'تازه‌سازی',
  'loc.empty': 'موقعیتی موجود نیست.',
  'loc.noMatch': 'کشوری پیدا نشد.',
  'mode.label': 'حالت محافظت',
  'mode.proxy': 'مرورگر و برنامه‌ها',
  'mode.tun': 'همه برنامه‌ها (TUN)',
  'mode.admin': 'حالت تمام‌برنامه نیازمند دسترسی مدیر است.',
  'mode.elevate': 'اجرا با دسترسی مدیر',
  'mode.next': 'حالت تغییر کرد — برای اعمال دوباره وصل شوید.',
  'mode.reconnect': 'اتصال مجدد',
  'metrics.down': 'دریافت',
  'metrics.up': 'ارسال',
  'metrics.quota': 'حجم باقی‌مانده',
  'metrics.total': 'مجموع {val}',
  'metrics.of': 'از {total}',
  'metrics.unknown': 'پس از اتصال',
  'exit.failed': 'بررسی IP خروجی با خطا روبه‌رو شد',
  'exit.failedText': 'تونل متصل است اما بررسی نشانی عمومی پاسخ نداد.',
  'details.toggle': 'جزئیات نشست و مسیر',
  'details.protocol': 'پروتکل',
  'details.server': 'سرور',
  'details.dns': 'DNS',
  'details.mode': 'حالت',
  'details.kill': 'کلید اضطراری',
  'details.route': 'مسیر اخیر',
  'common.on': 'روشن',
  'common.off': 'خاموش',
  'common.copy': 'کپی',
  'common.copied': 'کپی شد',
  'common.close': 'بستن',
  'common.offline': 'سرویس پس‌زمینه در دسترس نیست',
  'common.offlineText': 'سرویس محلی پاسخ نمی‌دهد. Todnet را دوباره اجرا کنید.',
  'common.trayTitle': 'Todnet در سینی سیستم فعال است',
  'common.trayText': 'تونل روشن می‌ماند. برای باز کردن روی نماد کلیک کنید.',
  'acct.title': 'حساب‌ها',
  'acct.signin': 'ورود با Firefox',
  'acct.create': 'ساخت حساب',
  'acct.forgot': 'فراموشی رمز؟',
  'acct.add': 'افزودن حساب',
  'acct.signout': 'خروج',
  'acct.email': 'ایمیل',
  'acct.password': 'گذرواژه',
  'acct.submit': 'ورود',
  'acct.captchaTitle': 'بررسی امنیتی',
  'acct.captchaHint': 'نویسه‌های تصویر را وارد کنید.',
  'acct.captchaSubmit': 'ادامه',
  'acct.verifyTitle': 'تایید ورود',
  'acct.verifyHint': 'کد ۶ رقمی ارسال‌شده به {email} را وارد کنید.',
  'acct.verifyBrowser': 'در مرورگر تایید کردید؟ ادامه',
  'acct.verifySubmit': 'تایید',
  'acct.subscribed': 'Mozilla VPN',
  'acct.exhausted': 'سهمیه تمام شده',
  'set.sec.protection': 'محافظت و شروع',
  'set.sec.appearance': 'ظاهر و زبان',
  'set.sec.advanced': 'استثناها و پیشرفته',
  'set.preset': 'الگوی محافظت',
  'set.preset.balanced': 'متعادل',
  'set.preset.strict': 'سخت‌گیرانه',
  'set.preset.custom': 'سفارشی',
  'set.autoConnect': 'اتصال هنگام اجرا',
  'set.verifyExit': 'بررسی IP خروجی',
  'set.killSwitch': 'کلید قطع اضطراری',
  'set.killSwitchSub': 'مسدودسازی ترافیک هنگام قطع تونل.',
  'set.directFallback': 'اتصال مستقیم جایگزین',
  'set.directFallbackSub': 'ارسال مستقیم ترافیک در صورت رد شدن توسط سرور.',
  'set.killBlocked': 'هنگام روشن بودن کلید اضطراری غیرفعال است.',
  'set.startup': 'اجرا هنگام ورود به ویندوز',
  'set.minimized': 'شروع کوچک‌شده در سینی سیستم',
  'set.sysProxy': 'تنظیم پراکسی سیستم ویندوز',
  'set.theme': 'پوسته',
  'set.theme.system': 'سیستم',
  'set.theme.light': 'روشن',
  'set.theme.dark': 'تیره',
  'set.lang': 'زبان',
  'set.bypass': 'دامنه‌های بدون تونل',
  'set.bypassPh': '*.example.com',
  'set.bypassApps': 'عبور برنامه‌ها از خارج تونل',
  'set.bypassAppsHint': 'برنامه‌های انتخاب‌شده مستقیم وصل می‌شوند، نه از طریق VPN. کلید قطع اضطراری هنگام قطعی تونل همچنان آن‌ها را مسدود می‌کند. ممکن است لازم باشد پردازش‌های کمکی برنامه جداگانه اضافه شوند.',
  'set.chooseApps': 'انتخاب برنامه‌های در حال اجرا…',
  'set.appSearch': 'جستجوی برنامه…',
  'set.appsFailed': 'فهرست برنامه‌های در حال اجرا دریافت نشد',
  'set.addApp': 'عبور {name} از خارج تونل',
  'set.removeApp': 'بازگرداندن {name} به تونل',
  'set.add': 'افزودن',
  'set.transport': 'پروتکل انتقال',
  'set.socks': 'درگاه SOCKS5',
  'set.http': 'درگاه HTTP',
  'set.doh': 'DNS خصوصی (DoH)',
  'set.saveLogs': 'ذخیره گزارش در app.log',
  'set.verbose': 'گزارش کامل',
  'set.diag': 'کپی اطلاعات عیب‌یابی',
  'set.diagCopied': 'کپی شد',
  'set.saved': 'ذخیره شد',
  'set.saveFailed': 'ذخیره تنظیم ناموفق بود',
  'set.portLocked': 'برای تغییر درگاه اتصال را قطع کنید',
  'set.disconnect': 'قطع اتصال',
  'logs.filter': 'فیلتر گزارش…',
  'logs.all': 'همه',
  'logs.follow': 'دنبال کردن',
  'logs.clear': 'پاک کردن',
  'logs.empty': 'هنوز گزارشی ثبت نشده است.',
  'logs.issueTitle': 'خطای اتصال',
  'logs.tunIssue': 'حالت تمام‌برنامه به دسترسی مدیر نیاز دارد.',
  'logs.quicIssue': 'HTTP/3 مسدود شد — انتقال را روی Auto یا HTTP/2 بگذارید.',
  'logs.warnTitle': 'هشدارهای ثبت‌شده',
  'logs.warnText': 'چند هشدار ثبت شد. در صورت خطا اطلاعات عیب‌یابی را کپی کنید.',
  'err.allowance': 'سهمیه ماهانه تمام شده است.',
  'err.tun': 'حالت تمام‌برنامه نیازمند اجرای برنامه با دسترسی مدیر است.',
  'err.quic': 'پروتکل QUIC مسدود شد. انتقال را تغییر دهید.',
  'err.timeout': 'سرور پاسخ نداد. کشور دیگری را امتحان کنید.',
  'err.generic': 'برقراری تونل VPN ناموفق بود.',
  'cmd.title': 'دسترسی سریع',
  'cmd.ph': 'نام فرمان یا کشور را بنویسید…',
  'banner.blocked': 'کلید اضطراری ترافیک را مسدود کرده است. برای رفع آن دوباره وصل شوید یا قطع کنید.',
  'banner.ipv6': 'IPv6 در حالت TUN محافظت نمی‌شود: ترافیک IPv6 ممکن است بیرون از تونل خارج شود.',
  'banner.settingsError': 'تنظیمات ذخیره‌شده خوانده نشد و مقادیر پیش‌فرض فعال است: {error}',
  'common.cancel': 'لغو',
  'win.views': 'بخش‌ها',
  'win.commands': 'فرمان‌ها',
  'win.minimize': 'کوچک‌کردن',
  'win.maximize': 'بزرگ‌کردن',
  'win.restore': 'بازگردانی',
  'win.close': 'پنهان در سینی',
  'acct.use': 'استفاده',
  'acct.active': 'فعال',
  'acct.remove': 'حذف {email}',
  'acct.removeConfirm': 'حذف {email}؟',
  'acct.removeConfirmText': 'نشست ذخیره‌شده این حساب از این دستگاه حذف می‌شود.',
  'acct.signoutConfirm': 'خارج می‌شوید؟',
  'acct.signoutConfirmText': 'تونل بسته می‌شود. حساب‌های ذخیره‌شده روی دستگاه می‌مانند.',
  'acct.captchaAlt': 'تصویر بررسی امنیتی',
  'login.err.invalidCredentials': 'ایمیل یا گذرواژه درست نیست.',
  'login.err.locked': 'این حساب Firefox قفل شده است.',
  'login.err.tooMany': 'تلاش‌های زیادی انجام شد. چند دقیقه صبر کنید و دوباره تلاش کنید.',
  'login.err.antiBot': 'بررسی ضدربات به تصویر دیگری نیاز دارد.',
  'err.required': 'ایمیل و گذرواژه را وارد کنید.',
  'err.invalidCode': 'کد ۶ رقمی را وارد کنید.',
  'set.portInvalid': 'درگاه‌های معتبر و متفاوت وارد کنید (۱ تا ۶۵۵۳۵).',
  'set.bypassInvalid': 'دامنه معتبر وارد کنید، مثلاً *.example.com.',
  'set.bypassDup': 'این دامنه از قبل مستثناست.',
  'transport.auto': 'خودکار',
  'logs.level': 'سطح',
  'logs.jump': 'پرش به آخر',
  'logs.cleared': 'گزارش از دید پاک شد',
  'logs.undo': 'بازگردانی',
};

const TABLES = { en, fa };
let lang = 'en';

export function setLocale(code) {
  lang = Object.prototype.hasOwnProperty.call(TABLES, code) ? code : 'en';
  document.documentElement.lang = lang;
  document.documentElement.dir = lang === 'fa' ? 'rtl' : 'ltr';
}

export function getLocale() { return lang; }

export function t(key, vars) {
  let s = (TABLES[lang] && TABLES[lang][key]) || en[key] || key;
  if (vars) {
    for (const [k, v] of Object.entries(vars)) s = s.replaceAll(`{${k}}`, () => String(v));
  }
  return s;
}

const dnCache = {};
export function countryName(code) {
  const cc = String(code || '').toUpperCase();
  if (!cc || cc === 'REC') return '';
  try {
    dnCache[lang] = dnCache[lang] || new Intl.DisplayNames([lang], { type: 'region' });
    return dnCache[lang].of(cc) || '';
  } catch {
    return '';
  }
}

export function formatBytes(n) {
  const v = Math.max(0, Number(n) || 0);
  if (v < 1024) return `${v} B`;
  const units = ['KB', 'MB', 'GB', 'TB'];
  let x = v / 1024;
  let i = 0;
  while (x >= 1024 && i < units.length - 1) { x /= 1024; i++; }
  return `${x.toFixed(x >= 100 ? 0 : x >= 10 ? 1 : 2)} ${units[i]}`;
}

export function formatDuration(ms) {
  const s = Math.max(0, Math.floor(ms / 1000));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m ${String(s % 60).padStart(2, '0')}s`;
  const h = Math.floor(m / 60);
  return `${h}h ${String(m % 60).padStart(2, '0')}m`;
}

export function collapseCountries(locations) {
  if (!Array.isArray(locations)) return [];
  const byCc = new Map();
  for (const loc of locations) {
    const cc = String(loc && loc.countryCode || '').toUpperCase();
    if (!cc || cc === 'REC') continue;
    const prev = byCc.get(cc);
    if (!prev || ((loc.latencyMs || 99999) < (prev.latencyMs || 99999))) byCc.set(cc, { ...loc, countryCode: cc });
  }
  return [...byCc.values()];
}

export function preferredLocation(settings, locations) {
  if (!settings || !Array.isArray(locations)) return null;
  const cc = String(settings.countryCode || '').toUpperCase();
  if (!cc) return null;
  return locations.find((l) => String(l.countryCode || '').toUpperCase() === cc) || null;
}

export function describeError(msg = '') {
  const m = String(msg).toLowerCase();
  if (m.includes('allowance') || m.includes('quota')) return { code: 'allowance', text: t('err.allowance') };
  if (m.includes('administrator') || m.includes('tun-needs-admin')) return { code: 'tun', text: t('err.tun') };
  if (m.includes('http/3') || m.includes('quic') || m.includes('udp')) return { code: 'quic', text: t('err.quic') };
  if (m.includes('timed out') || m.includes('timeout')) return { code: 'timeout', text: t('err.timeout') };
  return { code: 'generic', text: t('err.generic') };
}
