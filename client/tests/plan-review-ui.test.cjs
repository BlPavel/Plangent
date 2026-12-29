const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const Module = require('node:module');
const { parseHTML } = require('linkedom');
const { window } = parseHTML('<html><body><div id="app"></div></body></html>');
for (const key of ['window', 'document', 'HTMLElement', 'SVGElement', 'Element', 'Node']) global[key] = window[key];
Object.defineProperty(window.HTMLInputElement.prototype, 'checked', { configurable: true, get() { return this.testChecked ?? false }, set(value) { this.testChecked = !!value } });
Object.defineProperty(window.HTMLElement.prototype, 'open', { configurable:true, get() { return this.hasAttribute('open'); }, set(value) { if (value) this.setAttribute('open',''); else this.removeAttribute('open'); } });
global.requestAnimationFrame = callback => setTimeout(callback, 0);
global.cancelAnimationFrame = clearTimeout;
global.getComputedStyle = () => ({ transitionDelay: '0s', transitionDuration: '0s', animationDelay: '0s', animationDuration: '0s' });
window.getComputedStyle = global.getComputedStyle;
window.HTMLElement.prototype.scrollIntoView = function () {};
global.location = { protocol: 'http:', host: 'localhost' };
const sockets = [];
global.WebSocket = class {
  static OPEN = 1;
  readyState = 1;
  constructor() { sockets.push(this); }
  send() {}
  close() {}
};
const { createApp, h, ref, nextTick } = require('vue');
const { createPinia, setActivePinia } = require('pinia');
require('node:test').beforeEach(() => setActivePinia(createPinia()));
const { build } = require('esbuild');
const { parse, compileScript } = require('@vue/compiler-sfc');
async function component(file) {
  const bundle = await build({
    entryPoints: [path.resolve(file)], bundle: true, write: false, platform: 'node', format: 'cjs',
    external: ['vue', 'pinia'], loader: { '.css': 'empty' }, alias: { '@core': path.resolve('client/src/core'), '@shared': path.resolve('client/src/shared'), '@features': path.resolve('client/src/features') },
    plugins: [{ name: 'vue-test', setup(build) {
      build.onResolve({ filter: /^@features\/(agents|agent-chat|projects)$/ }, args => ({ path: args.path, namespace: 'mock' }));
      build.onLoad({ filter: /.*/, namespace: 'mock' }, () => ({ contents: `
        export { default as ReviewAgentControls } from '@features/agent-chat/components/ReviewAgentControls.vue';
        export { agentChatEndpoints } from '@features/agent-chat/api';
        export const ChatView = { props: ['sessionId'], render() { return 'Log of ' + this.sessionId; } };
        export const ChatComposer = { setup(_, { expose }) { expose({ content: () => [], clear: () => {} }); return () => null; } };
        export const useAgentsStore = () => ({ agents: [{id: 'agent', name: 'Test Agent'}, {id: 'settings-agent', name: 'Settings Agent'}] });
        export const ensureAgentCli = async () => ({ installed: true, state: 'done' });
        export const getAgentInstallMode = async () => 'ask';
        export const projectsEndpoints = { gitSettings: async () => ({ values: globalThis.reviewGitSettings ?? {} }) };
        export const useChatStore = () => ({ sessions: globalThis.reviewTestSessions ?? [{id: 'session', agent_id: 'agent', model: 'saved-model', metadata: {reasoningEffort: 'high'}}],
          put(session) { const index = this.sessions.findIndex(s => s.id === session.id); this.sessions[index] = session; },
          agentOptions: { agent: {} }, fetchAgentOptions: async () => {} });
        export const modelAndEffort = () => ({models: [{value:'saved-model',label:'Saved model'}], efforts:[{value:'high',label:'High'}]});
      `, loader: 'js' }));
      build.onResolve({ filter: /^\.\/UsageMeter\.vue$/ }, () => ({ path: 'meter', namespace: 'meter' }));
      build.onLoad({ filter: /.*/, namespace: 'meter' }, () => ({ contents: 'export default { render: () => null };' }));
      build.onLoad({ filter: /\.vue$/ }, args => {
        const { descriptor } = parse(fs.readFileSync(args.path, 'utf8'), { filename: args.path });
        return { contents: compileScript(descriptor, { id: args.path, inlineTemplate: true }).content, loader: 'ts', resolveDir: path.dirname(args.path) };
      });
    }}],
  });
  const mod = new Module(path.resolve('scripts/.plan-review-ui.cjs'), module);
  mod.filename = path.resolve('scripts/.plan-review-ui.cjs'); mod.paths = module.paths;
  mod._compile(bundle.outputFiles[0].text, mod.filename);
  return mod.exports.default;
}
async function flush() { await new Promise(r => setTimeout(r, 15)); await nextTick(); }
function button(text, root = document) {
  const value = [...root.querySelectorAll('button')].find(b => b.textContent.trim() === text);
  assert.ok(value, 'button: ' + text); return value;
}
async function click(text, root) { button(text, root).click(); await flush(); }
async function submit(root, text) {
  const field = root.querySelector('textarea'); field.value = text;
  field.dispatchEvent(new window.Event('input', {bubbles:true}));
  await nextTick();
  root.querySelector('form').dispatchEvent(new window.Event('submit', {bubbles:true,cancelable:true}));
  await flush();
}
test('plan review UI decisions, delivery, live remapping, answers, another round and queue lock', async () => {
  const calls = [], highlights = [], counts = [];
  let reviews = [{ id:'r1', task_id:'t', round:1, plan_version:1, session_id:'session', skill_id:'skill', overview:'Summary', coverage:[
    {requirement:'A requirement',steps:['p1'],status:'partial',remark_id:'one'}], status:'completed' }];
  const makeRemark = (id, step) => ({id, steps:[{id:step,deleted:false}],kind:'coverage',text:'Card '+id,suggestion:'Fix it',
    status:'open',decision:'',outdated:false,applied_version:null,closed:false,messages:[]});
  let detail = {review:reviews[0], remarks:[makeRemark('one','p1'),makeRemark('two','p2'),makeRemark('three','p3')]};
  global.fetch = async (url, options) => {
    const input = options.body ? JSON.parse(options.body) : undefined;
    calls.push({url, input, method:options.method});
    let result;
    if (url.endsWith('/plan-reviews')) result = reviews;
    else if (url.endsWith('/skills')) result = [];
    else if (url.endsWith('/recipients')) result = { sessions: [{ id: 'planner', title: 'Planner', available: true, busy: false }], default_session_id: 'planner' };
    else if (url.endsWith('/decision')) {
      const id = url.split('/').at(-2), card = detail.remarks.find(r => r.id === id);
      if (input.status !== undefined) {
        card.status = input.status; card.decision = input.comment;
        card.closed = input.closed ?? (input.status === 'rejected');
        if (input.comment) card.messages.push({id:'m'+calls.length,author:'developer',text:input.comment,sent:false});
      } else if (input.closed !== undefined) {
        card.closed = input.closed;
      }
      result = detail;
    } else if (url.endsWith('/discuss')) {
      for (const card of detail.remarks) for (const message of card.messages) message.sent = true;
      result = detail;
    } else if (url.endsWith('/send')) {
      for (const card of detail.remarks) if (['accepted','discussing'].includes(card.status)) { card.status = 'sent'; card.planner_session_id = 'planner'; }
      result = detail;
    } else if (url.endsWith('/launch')) {
      assert.equal(input.agent_id,'agent'); assert.equal(input.model,'saved-model'); assert.equal(input.reasoning_effort,'high');
      const review = {...reviews[0],id:'r2',round:2,status:'open'};
      reviews = [review,...reviews]; detail = {review, remarks:[]}; result = detail;
    } else if (url.endsWith('/r1') || url.endsWith('/r2')) result = detail;
    else throw Error('Unexpected '+url);
    return new Response(JSON.stringify(result),{status:200,headers:{'Content-Type':'application/json'}});
  };
  const Panel = await component('client/src/features/tasks/components/plan-review/PlanReviewPanel.vue');
  const locked = ref(false);
  const app = createApp({render:()=>h(Panel,{projectId:'p',taskId:'t',defaultAgentId:'agent',locked:locked.value,readonly:false,
    onHighlight:ids=>highlights.push(ids),onCounts:value=>counts.push(value)})});
  app.mount('#app'); await flush(); await flush();
  assert.match(document.body.textContent,/A requirement/);
  assert.deepEqual(counts.at(-1),{p1:1,p2:1,p3:1});
  await click('→ замечание 1'); assert.deepEqual(highlights.at(-1),['p1']);
  let cards = document.querySelectorAll('article');
  await click('Принять', cards[0]); await submit(cards[0],'After p2');
  // Discussion is with the reviewer; rejecting needs no reason and no form.
  await click('Обсудить', cards[1]); await submit(cards[1],'Why this order?');
  await click('Отклонить', cards[2]);
  const rejection = calls.filter(c => c.url.endsWith('/decision')).at(-1).input;
  assert.equal(rejection.status, 'rejected'); assert.equal(rejection.comment, '');
  assert.equal(document.querySelectorAll('article').length, 2);
  assert.match(document.body.textContent, /Замечание закрыто/);
  // The comment waits in its card until it is sent to the reviewer with the batch button.
  assert.equal(calls.filter(c => c.url.endsWith('/discuss')).length, 0);
  assert.match(document.body.textContent, /Ждёт отправки/);
  await click('Отправить ревьюеру (1)');
  assert.equal(calls.filter(c => c.url.endsWith('/discuss')).length, 1);
  assert.doesNotMatch(document.body.textContent, /Ждёт отправки/);
  // Nothing goes to the planner while a card is still being discussed.
  assert.equal(button('Отправить планировщику (1)').disabled, true);
  await click('Принять', document.querySelectorAll('article')[1]); await submit(document.querySelectorAll('article')[1],'Then fix the order');
  assert.equal(button('Отправить планировщику (2)').disabled, false);
  await click('Отправить планировщику (2)');
  await click('Отправить');
  assert.equal(calls.filter(c=>c.url.endsWith('/send')).length,1);
  // A sent card is never a dead end: it can be reopened.
  assert.ok(button('Вернуть', document.querySelectorAll('article')[0]));
  assert.equal([...document.querySelectorAll('article button')].some(b => b.textContent.trim() === 'Комментарий…'), false);
  assert.match(document.body.textContent, /Отправлено планировщику/);
  detail.remarks[0].steps = [{id:'p7',deleted:false}];
  detail.remarks[0].status = 'applied'; detail.remarks[0].outdated = true; detail.remarks[0].applied_version = 2;
  detail.remarks[1].steps = [{id:'p8',deleted:false}]; detail.remarks[1].status = 'answered';
  detail.remarks[1].messages.push({id:'answer',author:'planner',text:'Planner answer',sent:true});
  detail.remarks.push(makeRemark('four','p9'));
  sockets[0].onmessage({data:JSON.stringify({type:'plan_review_updated',taskId:'t'})});
  await flush(); await flush();
  assert.match(document.body.textContent,/Planner answer/);
  assert.equal(document.querySelectorAll('[role=status]').length > 0, true);
  assert.doesNotMatch(document.body.textContent,/к прежней редакции плана/);
  assert.match(document.body.textContent,/Открыть чат планировщика/);
  assert.match(document.body.textContent,/Планировщик ответил/);
  assert.deepEqual(counts.at(-1),{p9:1});
  cards = document.querySelectorAll('article');
  // Applied cards stay open until the developer explicitly closes them (like code review).
  assert.match(cards[0].textContent, /Card one/);
  assert.match(cards[0].textContent, /Учтено в плане/);
  assert.match(cards[1].textContent, /Card two/);
  await click('Закрыть', cards[0]);
  cards = document.querySelectorAll('article');
  assert.match(cards[0].textContent, /Card two/);
  assert.equal([...cards].some(card => /Card one/.test(card.textContent)), false);
  // Coverage links reveal only the requested closed card, without changing the preference.
  document.querySelector('.table-wrap button').click(); await flush();
  const appliedCard = [...document.querySelectorAll('article')].find(card => /Card one/.test(card.textContent));
  assert.ok(appliedCard);
  assert.match(appliedCard.textContent, /Учтено в плане/);
  assert.equal(document.querySelector('input[type=checkbox]').checked, false);
  const stepButton = [...appliedCard.querySelectorAll('button')].find(b=>b.textContent.trim()==='p7');
  stepButton.click(); await flush(); assert.deepEqual(highlights.at(-1),['p7']);
  locked.value = true; await flush();
  assert.equal([...document.querySelectorAll('button')].some(b => b.textContent.trim() === 'Новый раунд'), false);
  assert.equal(button('Отправить планировщику (0)').disabled,true);
  assert.equal([...document.querySelectorAll('article button')].some(b=>b.textContent==='Принять'),false);
  locked.value = false; await flush();
  await click('Новый раунд'); await click('Запустить новый раунд');
  assert.match(document.body.textContent,/Ревью выполняется/);
  assert.equal(calls.filter(c=>c.url.endsWith('/launch')).length,1);
  app.unmount();
});

test('review of a QA document: its own words, identifiers and quotes on cards, no coverage table, target in requests', async () => {
  const urls = [], highlights = [];
  const review = { id:'q1', task_id:'t', target:'qa', round:1, plan_version:3, session_id:'session', skill_id:null, overview:'QA summary', coverage:[], status:'completed' };
  const card = (id, steps, extra) => ({ id, steps, kind:'contradiction', text:'Card '+id, suggestion:'', status:'open', decision:'', outdated:false, applied_version:null, messages:[], quote:'', ...extra });
  const detail = { review, remarks:[card('one',[{id:'Q4',deleted:false}]), card('two',[],{kind:'suggestion',quote:'A free paragraph'})] };
  global.fetch = async url => {
    urls.push(url);
    let result;
    if (url.endsWith('/plan-reviews?target=qa')) result = [review];
    else if (url.endsWith('/skills?target=qa')) result = [{ id:'s1', title:'Dates', origin:'direct' }];
    else if (url.endsWith('/q1')) result = detail;
    else throw Error('Unexpected '+url);
    return new Response(JSON.stringify(result),{status:200,headers:{'Content-Type':'application/json'}});
  };
  const Panel = await component('client/src/features/tasks/components/plan-review/PlanReviewPanel.vue');
  const app = createApp({render:()=>h(Panel,{projectId:'p',taskId:'t',target:'qa',defaultAgentId:'agent',locked:true,readonly:false,onHighlight:ids=>highlights.push(ids)})});
  app.mount('#app'); await flush(); await flush();
  const text = document.body.textContent;
  assert.match(text, /Ревью QA/);
  assert.match(text, /Документ заморожен/);
  assert.doesNotMatch(text, /Покрытие материалов/);
  assert.doesNotMatch(text, /планировщик/i);
  assert.match(text, /QA summary/);
  assert.match(text, /Улучшение/);
  assert.match(text, /A free paragraph/);
  assert.ok(urls.every(url => url.includes('?target=qa') || url.endsWith('/q1')), urls.join('\n'));
  assert.equal(button('Отправить автору документа (0)').disabled, true);
  button('Q4').click(); await flush(); assert.deepEqual(highlights.at(-1), ['Q4']);
  app.unmount();
});


test('completed work keeps existing review cards resolvable without starting new work', async () => {
  const calls = [];
  const review = { id:'done-review', task_id:'t', target:'plan', round:1, plan_version:1, session_id:'session', skill_id:null, overview:'', coverage:[], status:'completed' };
  const card = (id, status) => ({ id, steps:[], kind:'risk', text:'Card '+id, suggestion:'', status, decision:'', outdated:false,
    applied_version: status === 'applied' ? 1 : null, closed:false,
    messages: status === 'answered' ? [{ id:'answer', author:'planner', text:'answer: done', sent:true }] : [] });
  const detail = { review, remarks:[card('answered','answered'), card('applied','applied'), card('open','open')] };
  global.fetch = async (url, options) => {
    const input = options?.body ? JSON.parse(options.body) : undefined;
    calls.push({ url, input, method: options?.method });
    let result;
    if (url.endsWith('/decision')) {
      const id = url.split('/').at(-2), item = detail.remarks.find(r => r.id === id);
      if (input.status !== undefined) { item.status = input.status; item.decision = input.comment; item.closed = input.closed ?? (input.status === 'rejected'); }
      else if (input.closed !== undefined) item.closed = input.closed;
      result = detail;
    } else if (url.endsWith('/done-review')) result = detail;
    else if (url.includes('/skills')) result = [];
    else if (url.endsWith('/plan-reviews')) result = [review];
    else throw Error('Unexpected ' + url);
    return new Response(JSON.stringify(result), { status:200, headers:{ 'Content-Type':'application/json' } });
  };
  const Panel = await component('client/src/features/tasks/components/plan-review/PlanReviewPanel.vue');
  const app = createApp({ render: () => h(Panel, { projectId:'p', taskId:'t', defaultAgentId:'agent', locked:false, readonly:true }) });
  app.mount('#app'); await flush(); await flush();
  try {
    assert.doesNotMatch(document.body.textContent, /Новый раунд/);
    assert.equal([...document.querySelectorAll('button')].some(b => b.textContent.trim().startsWith('Отправить ')), false);
    assert.match(document.body.textContent, /Работа завершена/);
    let cards = document.querySelectorAll('article');
    assert.equal(cards.length, 3);
    const answered = [...cards].find(entry => /Card answered/.test(entry.textContent));
    assert.ok(button('Принять', answered));
    assert.ok(button('Закрыть', answered));
    assert.equal([...answered.querySelectorAll('button')].some(b => ['Обсудить', 'Править текст'].includes(b.textContent.trim())), false);
    await click('Закрыть', answered);
    assert.equal(detail.remarks.find(item => item.id === 'answered').closed, true);
    const open = [...document.querySelectorAll('article')].find(entry => /Card open/.test(entry.textContent));
    await click('Принять', open);
    await submit(open, '');
    assert.equal(calls.filter(call => call.url.endsWith('/decision')).at(-1).input.status, 'accepted');
    const applied = [...document.querySelectorAll('article')].find(entry => /Card applied/.test(entry.textContent));
    await click('Закрыть', applied);
    assert.equal(detail.remarks.find(item => item.id === 'applied').closed, true);
  } finally { app.unmount(); }
});

test('completed preparation reviews show card activity only for a sent unanswered discussion', async () => {
  const { reactive } = require('vue');
  for (const target of ['architecture', 'qa', 'plan']) {
    globalThis.reviewTestSessions = reactive([{ id: 'session', agent_id: 'agent', status: 'thinking', metadata: {} }]);
    const review = { id: 'activity', task_id: 't', target, round: 1, session_id: 'session', status: 'completed', coverage: [], overview: 'Finished report' };
    const remark = { id: 'card', steps: [], kind: 'risk', text: 'Check', suggestion: '', status: 'open', decision: '', messages: [] };
    global.fetch = async url => new Response(JSON.stringify(url.includes('/activity') ? { review, remarks: [remark] } : [review]), { status: 200 });
    const Panel = await component('client/src/features/tasks/components/plan-review/PlanReviewPanel.vue');
    const app = createApp({ render: () => h(Panel, { projectId: 'p', taskId: 't', target, locked: true, readonly: false }) });
    app.mount('#app');
    try {
      await flush(); await flush();
      const activity = () => document.querySelector('.activity')?.textContent || '';
      assert.equal(activity(), '', target + ': the report turn is still finishing');
      remark.status = 'discussing'; remark.messages = [{ id: 'question', author: 'developer', text: 'Why?', sent: false }];
      const refresh = async () => { for (const socket of sockets) socket.onmessage?.({ data: JSON.stringify({ type: 'plan_review_updated', taskId: 't' }) }); await flush(); await flush(); };
      await refresh(); assert.equal(activity(), '', 'an unsent question is not an answer in progress');
      remark.messages[0].sent = true;
      await refresh(); assert.ok(activity(), target + ': the reviewer is answering a sent question');
      remark.messages.push({ id: 'answer', author: 'reviewer', text: 'Because', sent: true });
      await refresh(); assert.equal(activity(), '', 'a recorded answer ends card activity before the turn ends');
    } finally { app.unmount(); delete globalThis.reviewTestSessions; }
  }
});

test('plan, architecture and QA can stop from the journal and return to saved remarks', async () => {
  const { reactive } = require('vue');
  const Panel = await component('client/src/features/tasks/components/plan-review/PlanReviewPanel.vue');
  for (const target of ['plan', 'architecture', 'qa']) {
    const session = { id: 'reviewer', agent_id: 'agent', status: 'thinking', metadata: {} };
    globalThis.reviewTestSessions = reactive([session]);
    const review = { id: 'round', task_id: 't', target, round: 1, session_id: session.id, status: 'open', coverage: [] };
    const remark = { id: 'finding', steps: [], kind: 'risk', text: 'Saved finding', suggestion: '', status: 'open', decision: '', messages: [] };
    const cancellations = [];
    global.fetch = async (url, options) => {
      let value;
      if (url.endsWith('/agent-sessions/reviewer/cancel')) {
        cancellations.push(options.method);
        value = { session: { ...session, status: 'ready', metadata: { review_stopped: true } } };
      } else if (url.endsWith('/round')) value = { review, remarks: [remark] };
      else if (url.includes('/skills')) value = [];
      else value = [review];
      return new Response(JSON.stringify(value), { status: 200 });
    };
    const app = createApp({ render: () => h(Panel, { projectId: 'p', taskId: 't', target, locked: false, readonly: false }) });
    app.mount('#app');
    try {
      await flush(); await flush();
      assert.equal(button('Новый раунд').disabled, true);
      await click('Журнал');
      assert.match(document.body.textContent, /Log of reviewer/);
      assert.doesNotMatch(document.body.textContent, /Saved finding/);
      await click('Остановить');
      assert.deepEqual(cancellations, ['POST']);
      assert.match(document.body.textContent, /Ревью остановлено/);
      assert.equal(button('Новый раунд').disabled, false);
      assert.doesNotMatch(document.body.textContent, /Остановить/);
      await click('← Замечания');
      assert.match(document.body.textContent, /Saved finding/);
    } finally { app.unmount(); delete globalThis.reviewTestSessions; }
  }
});

test('closing a plan review card hides it at once and rolls back when the server refuses', async () => {
  const calls = [], pending = [];
  const review = { id:'fast-close', task_id:'t', target:'plan', round:1, plan_version:1, session_id:'session', skill_id:null, overview:'', coverage:[], status:'completed' };
  const card = (id, status) => ({ id, steps:[], kind:'risk', text:'Card '+id, suggestion:'', status, decision:'', outdated:false,
    applied_version: status === 'applied' ? 1 : null, closed:false, messages:[] });
  const detail = { review, remarks:[card('answered','answered'), card('applied','applied')] };
  global.fetch = (url, options) => {
    const input = options?.body ? JSON.parse(options.body) : undefined;
    calls.push({ url, input, method: options?.method });
    if (url.endsWith('/decision')) {
      const item = detail.remarks.find(r => r.id === url.split('/').at(-2));
      return new Promise(resolve => pending.push((status, body) => {
        let result = body;
        if (status === 200) { item.closed = input.closed; result = detail; }
        resolve(new Response(JSON.stringify(result), { status, headers: { 'Content-Type':'application/json' } }));
      }));
    }
    const result = url.includes('/skills') ? [] : url.endsWith('/plan-reviews') ? [review] : url.endsWith('/fast-close') ? detail : undefined;
    if (!result) throw Error('Unexpected ' + url);
    return Promise.resolve(new Response(JSON.stringify(result), { status:200, headers: { 'Content-Type':'application/json' } }));
  };
  const Panel = await component('client/src/features/tasks/components/plan-review/PlanReviewPanel.vue');
  const app = createApp({ render: () => h(Panel, { projectId:'p', taskId:'t', defaultAgentId:'agent', locked:false, readonly:false }) });
  app.mount('#app'); await flush(); await flush();
  try {
    const visible = id => [...document.querySelectorAll('article')].some(entry => entry.textContent.includes('Card ' + id));
    const cardOf = id => [...document.querySelectorAll('article')].find(entry => entry.textContent.includes('Card ' + id));
    button('Закрыть', cardOf('answered')).click();
    await flush();
    // The card disappears before the backend answers the close request.
    assert.equal(calls.filter(call => call.url.endsWith('/decision')).length, 1);
    assert.equal(visible('answered'), false);
    assert.match(document.body.textContent, /Замечание закрыто/);
    pending.shift()(200);
    await flush(); await flush();
    assert.equal(detail.remarks.find(item => item.id === 'answered').closed, true);
    assert.equal(visible('answered'), false);
    // A refused close brings the card back with the server error.
    button('Закрыть', cardOf('applied')).click();
    await flush();
    assert.equal(visible('applied'), false);
    pending.shift()(500, { error:'Close refused' });
    await flush(); await flush();
    assert.equal(detail.remarks.find(item => item.id === 'applied').closed, false);
    assert.equal(visible('applied'), true);
    assert.match(document.body.textContent, /Close refused/);
    assert.equal(button('Закрыть', cardOf('applied')).disabled, false);
  } finally { app.unmount(); }
});

test('plan review setup uses review agent settings, auto-fix defaults and sends auto_fix on launch', async () => {
  const calls = [];
  globalThis.reviewTestSessions = [];
  globalThis.reviewGitSettings = {
    review_agent_id: 'settings-agent', review_agent_model: 'settings-model', review_agent_effort: 'high',
    plan_review_auto_fix: true,
  };
  global.fetch = async (url, options) => {
    const input = options?.body ? JSON.parse(options.body) : undefined;
    calls.push({ url, input, method: options?.method });
    let result;
    if (url.endsWith('/plan-reviews/skills')) result = [{ id: 'skill-1', title: 'Skill One', origin: 'direct' }];
    else if (url.endsWith('/plan-reviews')) result = [];
    else if (url.endsWith('/launch')) result = {
      session_id: 'review-session',
      review: { id: 'r1', task_id: 't', target: 'plan', plan_version: 1, round: 1, session_id: 'review-session', skill_id: 'skill-1', overview: '', coverage: [], status: 'open' },
      remarks: [],
    };
    else throw Error('Unexpected ' + url);
    return Response.json(result);
  };
  const Panel = await component('client/src/features/tasks/components/plan-review/PlanReviewPanel.vue');
  const app = createApp({ render: () => h(Panel, { projectId: 'p', taskId: 't', defaultAgentId: 'default-agent', locked: false, readonly: false }) });
  app.mount('#app');
  try {
    await flush(); await flush(); await flush();
    assert.match(document.body.textContent, /Автоисправление замечаний/);
    assert.match(document.body.textContent, /Skill One/);
    const autoFixSwitch = document.querySelector('.setup-auto-fix input[type="checkbox"]');
    assert.ok(autoFixSwitch);
    assert.equal(Boolean(autoFixSwitch.checked || autoFixSwitch.hasAttribute('checked')), true);
    button('Новый агент').click(); await flush();
    button('Запустить ревью').click(); await flush(); await flush();
    const launched = calls.find(call => call.url.endsWith('/launch'));
    assert.ok(launched);
    assert.equal(launched.input.agent_id, 'settings-agent');
    assert.equal(launched.input.model, 'settings-model');
    assert.equal(launched.input.reasoning_effort, 'high');
    assert.equal(launched.input.skill_id, 'skill-1');
    assert.deepEqual(launched.input.auto_fix, { enabled: true, target: 'new' });
  } finally { app.unmount(); delete globalThis.reviewTestSessions; delete globalThis.reviewGitSettings; delete global.fetch; }
});

test('manual planner work does not offer the auto-fix Stop action', async () => {
  const { reactive } = require('vue');
  const reviewer = { id: 'reviewer', agent_id: 'agent', status: 'ready', metadata: {} };
  const planner = { id: 'planner', agent_id: 'agent', status: 'thinking', metadata: {} };
  globalThis.reviewTestSessions = reactive([reviewer, planner]);
  globalThis.reviewGitSettings = {};
  const review = { id: 'manual', task_id: 't', target: 'plan', round: 1, plan_version: 1, session_id: 'reviewer', skill_id: null, overview: '', coverage: [], status: 'completed' };
  const remark = { id: 'card', steps: [], kind: 'risk', text: 'Manual card', suggestion: '', status: 'sent', planner_session_id: 'planner', decision: '', outdated: false, applied_version: null, closed: false, messages: [] };
  global.fetch = async url => {
    let value;
    if (url.endsWith('/manual')) value = { review, remarks: [remark] };
    else if (url.includes('/skills')) value = [];
    else if (url.endsWith('/plan-reviews')) value = [review];
    else throw Error('Unexpected ' + url);
    return Response.json(value);
  };
  const Panel = await component('client/src/features/tasks/components/plan-review/PlanReviewPanel.vue');
  const app = createApp({ render: () => h(Panel, { projectId: 'p', taskId: 't', defaultAgentId: 'agent', locked: false, readonly: false }) });
  app.mount('#app');
  try {
    await flush(); await flush(); await flush();
    assert.match(document.body.textContent, /Manual card/);
    assert.equal([...document.querySelectorAll('button')].some(b => b.textContent.trim() === 'Остановить'), false);
  } finally { app.unmount(); delete globalThis.reviewTestSessions; delete globalThis.reviewGitSettings; delete global.fetch; }
});

test('plan review panel keeps Stop available while the auto-fix recipient is working', async () => {
  const { reactive } = require('vue');
  const reviewer = { id: 'reviewer', agent_id: 'agent', status: 'ready', metadata: { plan_review_auto_fix_recipient_session_id: 'author' } };
  const author = { id: 'author', agent_id: 'agent', status: 'thinking', metadata: {} };
  globalThis.reviewTestSessions = reactive([reviewer, author]);
  globalThis.reviewGitSettings = {};
  const review = { id: 'auto', task_id: 't', target: 'plan', round: 1, plan_version: 1, session_id: 'reviewer', skill_id: null, overview: '', coverage: [], status: 'completed' };
  const cancellations = [];
  global.fetch = async (url, options) => {
    let value;
    if (url.endsWith('/agent-sessions/reviewer/cancel')) {
      cancellations.push(options.method);
      value = { session: { ...reviewer, status: 'ready', metadata: { ...reviewer.metadata, review_stopped: true } } };
    } else if (url.endsWith('/auto')) value = { review, remarks: [] };
    else if (url.includes('/skills')) value = [];
    else if (url.endsWith('/plan-reviews')) value = [review];
    else throw Error('Unexpected ' + url);
    return Response.json(value);
  };
  const Panel = await component('client/src/features/tasks/components/plan-review/PlanReviewPanel.vue');
  const app = createApp({ render: () => h(Panel, { projectId: 'p', taskId: 't', defaultAgentId: 'agent', locked: false, readonly: false }) });
  app.mount('#app');
  try {
    await flush(); await flush(); await flush();
    const stop = button('Остановить');
    assert.ok(stop);
    stop.click(); await flush(); await flush();
    assert.deepEqual(cancellations, ['POST']);
  } finally { app.unmount(); delete globalThis.reviewTestSessions; delete globalThis.reviewGitSettings; delete global.fetch; }
});
