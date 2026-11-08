/**
 * Тонкая обёртка над Telegram WebApp SDK.
 * Вне Telegram (обычный браузер) всё мягко деградирует.
 */

type TgWebApp = {
  initData: string;
  initDataUnsafe: {
    user?: {
      id: number;
      first_name: string;
      last_name?: string;
      username?: string;
      photo_url?: string;
    };
  };
  ready: () => void;
  expand: () => void;
  close: () => void;
  setHeaderColor: (color: string) => void;
  setBackgroundColor: (color: string) => void;
  openLink: (url: string) => void;
  openTelegramLink: (url: string) => void;
  HapticFeedback?: {
    impactOccurred: (style: 'light' | 'medium' | 'heavy' | 'soft' | 'rigid') => void;
    notificationOccurred: (type: 'error' | 'success' | 'warning') => void;
    selectionChanged: () => void;
  };
  BackButton: {
    show: () => void;
    hide: () => void;
    onClick: (cb: () => void) => void;
    offClick: (cb: () => void) => void;
  };
  MainButton: {
    setText: (text: string) => void;
    show: () => void;
    hide: () => void;
    enable: () => void;
    disable: () => void;
    showProgress: (leaveActive?: boolean) => void;
    hideProgress: () => void;
    onClick: (cb: () => void) => void;
    offClick: (cb: () => void) => void;
  };
  version: string;
  colorScheme: string;
};

declare global {
  interface Window {
    Telegram?: { WebApp?: TgWebApp };
  }
}

export const tg: TgWebApp | undefined = (() => {
  const real = window.Telegram?.WebApp;
  if (real?.initData) return real;

  // тестовый режим вне Telegram: подписанный initData кладётся в sessionStorage
  // (см. tools/gen_initdata.py) — приложение полностью работает в обычном браузере
  const mockData = sessionStorage.getItem("tgmock");
  if (!mockData) return undefined;
  try {
    const userField = decodeURIComponent(
      mockData.split("&").find((p) => p.startsWith("user="))?.slice(5) ?? "{}",
    );
    const user = JSON.parse(userField);
    (window as any).Telegram = {
      WebApp: {
        initData: mockData,
        initDataUnsafe: { user },
        ready() {},
        expand() {},
        close() {},
        setHeaderColor() {},
        setBackgroundColor() {},
        openLink: (url: string) => window.open(url, "_blank"),
        HapticFeedback: { impactOccurred() {}, notificationOccurred() {}, selectionChanged() {} },
        version: "7.10",
        colorScheme: "dark",
      },
    };
  } catch {
    return undefined;
  }
  return (window as any).Telegram?.WebApp;
})();

export const isTelegram = Boolean(tg?.initData);

export function initTelegram(): void {
  if (!tg) return;
  tg.ready();
  tg.expand();
  try {
    tg.setHeaderColor('#070312');
    tg.setBackgroundColor('#070312');
  } catch {
    // старые клиенты не знают эти методы — не критично
  }
}

/** Подписанные данные для заголовка X-Telegram-Init-Data. */
export function getInitData(): string {
  return tg?.initData ?? '';
}

/** Данные пользователя без подписи — только для отображения (аватар, имя). */
export function tgUser() {
  return tg?.initDataUnsafe?.user ?? null;
}

export function hapticTap(style: 'light' | 'medium' | 'heavy' = 'light'): void {
  tg?.HapticFeedback?.impactOccurred(style);
}

export function hapticNotify(type: 'success' | 'error' | 'warning'): void {
  tg?.HapticFeedback?.notificationOccurred(type);
}

export function hapticSelect(): void {
  tg?.HapticFeedback?.selectionChanged();
}

export function openPayLink(url: string): void {
  if (!tg) {
    window.open(url, '_blank');
    return;
  }
  // ссылки CryptoBot — внешние, openLink корректно их открывает
  tg.openLink(url);
}
