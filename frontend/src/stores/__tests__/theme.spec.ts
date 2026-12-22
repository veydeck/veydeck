import { beforeEach, describe, expect, it } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { getStoredTheme, useThemeStore } from '@/stores/theme'

describe('主控明暗主题', () => {
  beforeEach(() => {
    localStorage.clear()
    setActivePinia(createPinia())
  })

  it('缺少偏好或值无效时使用浅色', () => {
    expect(getStoredTheme()).toBe('light')
    localStorage.setItem('veydeck_theme', 'invalid')
    expect(getStoredTheme()).toBe('light')
  })

  it('从本地恢复主题并同步文档、原生控件和存储', () => {
    localStorage.setItem('veydeck_theme', 'dark')
    const store = useThemeStore()
    store.initializeTheme()
    expect(store.isDark).toBe(true)
    expect(document.documentElement.dataset.theme).toBe('dark')
    expect(document.documentElement.style.colorScheme).toBe('dark')
    store.toggleTheme()
    expect(store.currentTheme).toBe('light')
    expect(document.documentElement.dataset.theme).toBe('light')
    expect(document.documentElement.style.colorScheme).toBe('light')
    expect(getStoredTheme()).toBe('light')
  })
})
