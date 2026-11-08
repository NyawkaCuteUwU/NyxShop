/** @type {import('tailwindcss').Config} */
export default {
  content: ['./index.html', './src/**/*.{ts,tsx}'],
  theme: {
    extend: {
      colors: {
        // глубокий космос — подложка под стеклом
        onyx: {
          950: '#070312',
          900: '#0D0518',
          850: '#140B24',
          800: '#1B1130',
          700: '#251A40',
          600: '#322452',
        },
        crisp: {
          DEFAULT: '#FFFFFF',
          soft: '#F4F2FA',
          dim: '#B9B3CC',
          faint: '#7E7699',
        },
        // аврора: фиолетовый → пурпурный → розовый
        aurora: {
          violet: '#8B5CF6',
          purple: '#A855F7',
          pink: '#EC4899',
          fuchsia: '#D946EF',
          indigo: '#6366F1',
          light: '#C4B5FD',
        },
      },
      fontFamily: {
        sans: [
          'Manrope',
          '-apple-system',
          'BlinkMacSystemFont',
          'SF Pro Display',
          'SF Pro Text',
          'Segoe UI',
          'Roboto',
          'sans-serif',
        ],
        mono: ['SF Mono', 'JetBrains Mono', 'Consolas', 'monospace'],
      },
      boxShadow: {
        'aurora': '0 4px 24px rgba(168, 85, 247, 0.38), 0 1px 6px rgba(236, 72, 153, 0.22)',
        'aurora-soft': '0 2px 14px rgba(168, 85, 247, 0.30)',
        'glass': '0 8px 32px rgba(3, 1, 12, 0.45), inset 0 1px 0 rgba(255, 255, 255, 0.14)',
        'glass-lg': '0 16px 48px rgba(3, 1, 12, 0.55), inset 0 1px 0 rgba(255, 255, 255, 0.16)',
        'tabbar': '0 12px 40px rgba(3, 1, 12, 0.6), inset 0 1px 0 rgba(255, 255, 255, 0.14)',
      },
      keyframes: {
        shimmer: {
          '0%': { backgroundPosition: '-200% 0' },
          '100%': { backgroundPosition: '200% 0' },
        },
        'fade-up': {
          '0%': { opacity: '0', transform: 'translateY(10px)' },
          '100%': { opacity: '1', transform: 'translateY(0)' },
        },
        pop: {
          '0%': { transform: 'scale(1)' },
          '50%': { transform: 'scale(1.3)' },
          '100%': { transform: 'scale(1)' },
        },
        'sheet-up': {
          '0%': { transform: 'translateY(100%)' },
          '100%': { transform: 'translateY(0)' },
        },
      },
      animation: {
        shimmer: 'shimmer 1.6s linear infinite',
        'fade-up': 'fade-up 0.3s cubic-bezier(0.32, 0.72, 0, 1) both',
        pop: 'pop 0.35s cubic-bezier(0.34, 1.56, 0.64, 1)',
        'sheet-up': 'sheet-up 0.38s cubic-bezier(0.32, 0.72, 0, 1)',
      },
    },
  },
  plugins: [],
};