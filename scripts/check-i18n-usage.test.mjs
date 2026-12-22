/** 翻译检查器回归测试。使用独立词典和源码片段，避免污染应用翻译。 */
import test from 'node:test'
import assert from 'node:assert/strict'
import { audit, localeKeys, scanBackend, scanFrontend } from './check-i18n-usage.mjs'

/** 以虚拟文件运行和命令行相同的检查逻辑。 */
function check(messages, files, english = messages) {
  const links = new Map()
  const zh = localeKeys('zh.ts', 'const zh = ' + messages, links)
  const en = localeKeys('en.ts', 'export default ' + english, links)
  return audit(
    zh,
    en,
    (record) => {
      for (const [file, code] of Object.entries(files)) {
        if (/\.(rs|sql)$/.test(file)) scanBackend(file, code, record)
        else scanFrontend(file, code, record)
      }
    },
    links,
  )
}

test('Vue 脚本、插值、菜单配置和指令均有效，注释、类型和普通模板文本无效', () => {
  const messages = "{ nav:{name:'',edit:'',copy:'',close:'',more:'',unused:''} }"
  const files = {
    'View.vue': `<script setup lang="ts">
    // t('nav.unused')
    type Ignored = 'nav.unused'
    const items=[{label:'nav.name'}]
    i18n.global.t('nav.edit')
    </script>
    <template>
    <!-- {{ t('nav.unused') }} -->
    <button :title="t('nav.copy')">{{ $t('nav.close') }}</button>
    <i18n-t keypath="nav.more"/>nav.unused
    </template>`,
  }
  assert.deepEqual(check(messages, files), ['zh.ts:1 未使用 nav.unused'])
})

test('动态模板和加号拼接保留后缀并限制层级，不豁免同目录其他键', () => {
  const messages =
    "{ app:{nodes:{precheck:{status:{passedShort:'',old:'',deep:{lostShort:''}}}},services:{db:'',web:''}} }"
  const files = {
    'View.ts':
      "t(`app.nodes.precheck.status.${value}Short`); const key='app.services.'+role; t(key)",
  }
  assert.deepEqual(check(messages, files), [
    'zh.ts:1 未使用 app.nodes.precheck.status.old',
    'zh.ts:1 未使用 app.nodes.precheck.status.deep.lostShort',
  ])
})

test('缺失键、三元表达式、语言不一致和未使用键报告原始行号', () => {
  const files = {
    'View.vue': `<template>
    <button>{{ t(ok ? 'ui.save' : 'ui.typo') }}</button>
    </template>`,
  }
  assert.deepEqual(
    check("{ui:{save:'',\nextra:'',\nunused:''}}", files, "{ui:{save:'',unused:''}}"),
    ['View.vue:2 缺少翻译 ui.typo', 'zh.ts:2 缺少英文翻译 ui.extra', 'zh.ts:3 未使用 ui.unused'],
  )
})

test('只跟随实际使用的链接消息，支持链式引用并终止循环', () => {
  const files = { 'View.ts': "t('ui.start')" }
  assert.deepEqual(
    check("{ui:{start:'@:ui.next',next:'@.lower:ui.start',old:'@:ui.lost',lost:''}}", files),
    ['zh.ts:1 未使用 ui.old', 'zh.ts:1 未使用 ui.lost'],
  )
  assert.deepEqual(check("{ui:{start:'@:ui.missing'}}", files), ['zh.ts:1 缺少翻译 ui.missing'])
})

test('应用注册、跨命名空间后端消息和日志注册生效，注销事件无法通过动态回退逃过检查', () => {
  const messages =
    "{app:{demo:{appName:''},operationLog:{events:{user_login:'',old:''}}},fileBrowser:{capture:''}}"
  const files = {
    'init.sql': "('demo','app.demo.appName')",
    'handler.rs': '.with_message_key("fileBrowser.capture") // "api.ignored"',
    'crates/veydeck/src/services/logging.rs':
      'const REGISTERED_EVENT_GROUPS: &[T] = &[\n events!(Auth,false,["user_login","missing"])];\nfn registered_event(){}',
    'View.ts': 'const key = `app.operationLog.events.${code}`; t(key)',
  }
  assert.deepEqual(check(messages, files), [
    'crates/veydeck/src/services/logging.rs:2 缺少翻译 app.operationLog.events.missing',
    'zh.ts:1 未使用 app.operationLog.events.old',
  ])
})

test('多个动态路径分段匹配，纯变量不能放行整个词典', () => {
  assert.deepEqual(
    check("{ui:{tab:{name:'',old:''},extra:''}}", { 'View.ts': 't(key); t(`ui.${tab}.name`)' }),
    ['zh.ts:1 未使用 ui.tab.old', 'zh.ts:1 未使用 ui.extra'],
  )
})

test('多段拼接不把中间前缀识别成完整键或额外放宽匹配范围', () => {
  const messages = "{app:{nodes:{onlineShort:'',onlineLong:'',unused:''}}}"
  const files = { 'View.ts': "t('app.nodes.' + status + 'Short')" }
  assert.deepEqual(check(messages, files), [
    'zh.ts:1 未使用 app.nodes.onlineLong',
    'zh.ts:1 未使用 app.nodes.unused',
  ])
})

test('已知命名空间内的配置键缺失时报告引用位置', () => {
  const messages = "{ui:{name:''}}"
  const files = { 'View.ts': "const options = ['ui.name', 'ui.missing']" }
  assert.deepEqual(check(messages, files), ['View.ts:1 缺少翻译 ui.missing'])
})
