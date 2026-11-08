import { getInitData } from './telegram';

const BASE = import.meta.env.VITE_API_URL ?? '';

export class ApiError extends Error {
  status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

async function request<T>(path: string, init?: RequestInit): Promise<T> {
  const headers: Record<string, string> = {
    'Content-Type': 'application/json',
    ...(init?.headers as Record<string, string> | undefined),
  };

  const initData = getInitData();
  if (initData) {
    headers['X-Telegram-Init-Data'] = initData;
  }

  const res = await fetch(`${BASE}${path}`, { ...init, headers });

  if (!res.ok) {
    let message = `ошибка ${res.status}`;
    try {
      const body = await res.json();
      if (body?.error) message = body.error;
    } catch {
      // тело не JSON — оставляем общий текст
    }
    throw new ApiError(res.status, message);
  }

  if (res.status === 204) return undefined as T;
  return (await res.json()) as T;
}

// ---------- типы ----------

export interface Category {
  id: number;
  parent_id: number | null;
  title: string;
  description: string | null;
  cat_type: string;
  is_active: boolean;
  sort_order: number;
}

export interface BulkTier {
  min_qty: number;
  price: string;
}

export interface Product {
  id: number;
  category_id: number;
  title: string;
  description: string | null;
  price: string | null;
  kind: string;
  bulk_tiers: BulkTier[] | null;
  is_active: boolean;
  stock_count: number;
  /**
   * Можно ли купить прямо сейчас. У товаров «через исполнителя» склада нет,
   * поэтому `stock_count` у них ноль — но купить их можно.
   */
  available: boolean;
}

export interface Order {
  id: number;
  product_id: number;
  kind: string;
  status: string;
  quantity: number;
  price: string;
  created_at: string;
  paid_at: string | null;
  cancelled_at: string | null;
  product_title: string;
}

export interface Profile {
  id: number;
  tg_id: number;
  username: string | null;
  first_name: string | null;
  last_name: string | null;
  balance_buyer: string;
  balance_executor: string;
  is_admin: boolean;
  photo_url: string | null;
}

export interface Transaction {
  id: number;
  type: string;
  amount: string;
  balance_after: string;
  created_at: string;
}

export interface AdminStats {
  total_orders: number;
  completed_orders: number;
  total_revenue: string;
  active_orders: number;
  total_users: number;
  db_size_bytes: number;
}

// ---------- API ----------

export const api = {
  categories: () =>
    request<{ categories: Category[] }>('/api/catalog/categories'),

  products: (categoryId?: number) =>
    request<{ products: Product[] }>(
      `/api/catalog/products${categoryId ? `?category_id=${categoryId}` : ''}`,
    ),

  topProducts: () => request<{ products: Product[] }>('/api/catalog/top'),

  search: (q: string) =>
    request<{ products: Product[] }>(
      `/api/catalog/products?q=${encodeURIComponent(q)}`,
    ),

  createOrder: (productId: number, quantity: number) =>
    request<{ order_id: number; price: string }>('/api/orders', {
      method: 'POST',
      body: JSON.stringify({ product_id: productId, quantity }),
    }),

  payOrder: (orderId: number) =>
    request<{ pay_url: string }>(`/api/orders/${orderId}/pay`, {
      method: 'POST',
    }),

  cancelOrder: (orderId: number) =>
    request<void>(`/api/orders/${orderId}/cancel`, { method: 'POST' }),

  orders: () => request<{ orders: Order[] }>('/api/orders'),

  profile: () => request<Profile>('/api/profile'),

  balance: () =>
    request<{ balance_buyer: string; balance_executor: string }>(
      '/api/profile/balance',
    ),

  transactions: () =>
    request<{ transactions: Transaction[] }>('/api/profile/transactions'),

  deposit: (amount: string) =>
    request<{ pay_url: string }>('/api/profile/deposit', {
      method: 'POST',
      body: JSON.stringify({ amount }),
    }),

  adminAuth: (password: string) =>
    request<{ ok: boolean }>('/api/admin/auth', {
      method: 'POST',
      headers: { 'X-Admin-Password': password },
      body: JSON.stringify({ password }),
    }),

  adminStats: (password: string) =>
    request<{ stats: AdminStats }>('/api/admin/stats', {
      headers: { 'X-Admin-Password': password },
    }),
};

/** Формат цены: "12.5" -> "12.50 USDT" */
export function fmtMoney(v: string | number): string {
  const n = typeof v === 'string' ? parseFloat(v) : v;
  if (Number.isNaN(n)) return `${v} USDT`;
  return `${n.toFixed(2)} USDT`;
}

export function fmtDate(iso: string): string {
  const d = new Date(iso);
  return d.toLocaleDateString('ru-RU', { day: 'numeric', month: 'short' }) +
    ', ' +
    d.toLocaleTimeString('ru-RU', { hour: '2-digit', minute: '2-digit' });
}
