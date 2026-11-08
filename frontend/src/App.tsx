import { useEffect, useState } from 'react';
import { BottomNav, Tab } from './components/layout/BottomNav';
import { ShopPage } from './pages/ShopPage';
import { OrdersPage } from './pages/OrdersPage';
import { ProfilePage } from './pages/ProfilePage';
import { ToastHost } from './components/ui/Toast';
import { SilkBackground } from './components/ui/SilkBackground';
import { initTelegram, isTelegram } from './lib/telegram';

export default function App() {
  const [tab, setTab] = useState<Tab>('shop');
  const [refreshKey, setRefreshKey] = useState(0);

  useEffect(() => {
    initTelegram();
  }, []);

  const bumpRefresh = () => setRefreshKey((k) => k + 1);

  return (
    <div className="min-h-screen">
      <SilkBackground />

      <div className="relative z-10">
        {!isTelegram && (
          <div className="mx-auto max-w-md px-4 pt-3">
            <div className="glass rounded-2xl px-4 py-2.5 text-[13px] text-aurora-light">
              Открой через Telegram — так приложение получит твой профиль и оплату
            </div>
          </div>
        )}

        <main className="safe-bottom safe-top mx-auto max-w-md" key={tab}>
          <div className="fade-up">
            {tab === 'shop' && <ShopPage onOrdered={bumpRefresh} />}
            {tab === 'orders' && <OrdersPage refreshKey={refreshKey} />}
            {tab === 'profile' && <ProfilePage refreshKey={refreshKey} />}
          </div>
        </main>

        <BottomNav active={tab} onChange={setTab} />
        <ToastHost />
      </div>
    </div>
  );
}