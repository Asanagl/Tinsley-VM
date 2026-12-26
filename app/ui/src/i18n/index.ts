import i18n from 'i18next';
import { initReactI18next } from 'react-i18next';
import { zhCN } from './zh-CN';
import { enUS } from './en-US';

function safeGetLang(): string | null {
  try {
    return typeof window !== 'undefined' ? window.localStorage.getItem('tinsley_lang') : null;
  } catch {
    return null;
  }
}

const savedLang = safeGetLang();

i18n.use(initReactI18next).init({
  resources: {
    'zh-CN': { translation: zhCN },
    'en-US': { translation: enUS },
  },
  lng: savedLang === 'en-US' ? 'en-US' : 'zh-CN',
  fallbackLng: 'zh-CN',
  interpolation: {
    escapeValue: false,
  },
});

export function setAppLanguage(lang: 'zh-CN' | 'en-US') {
  i18n.changeLanguage(lang);
  try {
    if (typeof window !== 'undefined') {
      window.localStorage.setItem('tinsley_lang', lang);
    }
  } catch {
    // ignore storage restriction
  }
}

export default i18n;
