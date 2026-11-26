/* 坏DJ工具箱 · rekordbox 式三栗浏览骨架
   左栗 = 音乐来源（音乐收藏 / 歌单树 / 我的下载）· 中栗 = 曲目列表（列头照 rekordbox 习惯）
   右栗 = 选中曲目的资料（Info 面板）。
   边界：组件只显示与选择，不写曲库、不打开音频；每一个数字都来自后端这一次真实读取。 */
(()=>{
'use strict';
const ROW_H=46,PAGE=300,OVERSCAN=6,COLUMNS=[
 {key:'cover',label:'',width:'40px',sort:null},
 {key:'title',label:'曲名',sort:'title',grow:true},
 {key:'artist',label:'艺人',sort:'artist',width:'150px'},
 {key:'bpm',label:'BPM',sort:'bpm',width:'54px',align:'right'},
 {key:'key',label:'调',sort:null,width:'46px'},
 {key:'length',label:'时长',sort:'length',width:'56px',align:'right'},
 {key:'rating',label:'星级',sort:'rating',width:'66px'},
 {key:'genre',label:'风格',sort:null,width:'120px'},
 {key:'notes',label:'备注',sort:null,width:'150px'},
 {key:'state',label:'状态',sort:null,width:'72px',align:'right'},
];
const el=(tag,cls,text)=>{const n=document.createElement(tag);if(cls)n.className=cls;if(text!=null)n.textContent=text;return n;};
const fmt=n=>Number.isFinite(n)?n.toLocaleString('zh-CN'):'—';
const stars=n=>{const v=Math.max(0,Math.min(5,Number(n)||0));return v?'★'.repeat(v)+'☆'.repeat(5-v):'☆☆☆☆☆';};

function create(root,options){
 const state={
  tree:null,nodes:[],index:new Map(),children:new Map(),
  expanded:new Set(),checked:new Set(),allLibrary:true,onlyChecked:false,query:'',
  source:'library',tracks:[],byId:new Map(),total:0,loaded:0,loading:false,
  trackQuery:'',filter:'all',sort:'playlist',
  includeAll:true,uncheckedTracks:new Set(),checkedTracks:new Set(),
  focus:null,focused:new Set(),
 };
 const request=options.request||(()=>{});
 const emit=()=>{if(options.onChange)options.onChange(api.state);};
 const text=(id,v)=>{const n=document.getElementById(id);if(n)n.textContent=v??'';};

 // ---------- 左栗：歌单树 ----------
 const search=el('input','rb-search');search.type='search';search.placeholder='搜索歌单或文件夹';search.autocomplete='off';
 search.setAttribute('aria-label','搜索歌单或文件夹');
 const btnAll=el('button','rb-mini','全选'),btnInvert=el('button','rb-mini','反选'),btnClear=el('button','rb-mini','清零');
 const onlyChecked=el('input');onlyChecked.type='checkbox';
 const onlyLabel=el('label','rb-only');onlyLabel.append(onlyChecked,el('span',null,'只看已勾选'));
 const treeCount=el('span','rb-count','');
 const treeBox=el('div','rb-tree');treeBox.setAttribute('role','group');treeBox.setAttribute('aria-label','歌单');
 const libraryRow=el('button','rb-library');libraryRow.type='button';
 const downloadsRow=el('button','rb-library rb-downloads');downloadsRow.type='button';
 const left=el('aside','rb-sources');
 const head=el('div','rb-sources-head');
 head.append(el('div','rb-sources-title',null),el('strong',null,'音乐来源'),search,
  (()=>{const t=el('div','rb-tree-tools');t.append(btnAll,btnInvert,btnClear);return t;})(),
  (()=>{const t=el('div','rb-tree-tools rb-tree-tools2');t.append(onlyLabel,treeCount);return t;})());
 head.firstChild.append(el('strong',null,'音乐来源'));
 left.append(head,treeBox,libraryRow,downloadsRow);

 // ---------- 中栗：曲目列表 ----------
 const scopeText=el('span','rb-scope','');
 const trackSearch=el('input','rb-search rb-search-tracks');trackSearch.type='search';trackSearch.placeholder='搜索曲名、艺人或风格';trackSearch.autocomplete='off';
 trackSearch.setAttribute('aria-label','搜索曲名、艺人或风格');
 const tAll=el('button','rb-mini','全选'),tInvert=el('button','rb-mini','反选'),tClear=el('button','rb-mini','清零');
 const countText=el('span','rb-count','');
 const chips=el('div','rb-chips');
 const CHIPS=[['all','全部'],['incomplete','待补齐'],['rated','未打星'],['coverless','缺封面'],['nobpm','没测速']];
 const chipButtons=new Map();
 for(const [key,label] of CHIPS){const b=el('button','rb-chip',label);b.type='button';b.addEventListener('click',()=>{state.filter=key;renderChips();renderTracks();});chipButtons.set(key,b);chips.append(b);}
 const headRow=el('div','rb-headrow');
 const cellMap=new Map();
 for(const col of COLUMNS){
  const cell=el('span','rb-col',col.label);
  if(col.width)cell.style.width=col.width;
  if(col.grow)cell.classList.add('rb-col-grow');
  if(col.align==='right')cell.classList.add('rb-col-right');
  if(col.sort){cell.classList.add('rb-col-sortable');cell.tabIndex=0;cell.setAttribute('role','button');cell.setAttribute('aria-label','按'+col.label+'排序');cell.addEventListener('click',()=>{state.sort=state.sort===col.sort?'playlist':col.sort;requestTracks(true);});}
  cellMap.set(col.key,cell);headRow.append(cell);
 }
 const rowsBox=el('div','rb-rows');rowsBox.tabIndex=0;rowsBox.setAttribute('role','listbox');rowsBox.setAttribute('aria-label','曲目列表');
 const spacer=el('div','rb-spacer'),windowBox=el('div','rb-window');rowsBox.append(spacer,windowBox);
 const footNote=el('span','rb-foot-note','');
 const center=el('section','rb-center');
 const toolbar=el('div','rb-toolbar');
 const line1=el('div','rb-tracks-line');line1.append(scopeText,el('span','rb-grow'),trackSearch,countText);
 const line2=el('div','rb-tracks-line');line2.append(chips,el('span','rb-grow'),tAll,tInvert,tClear);
 toolbar.append(line1,line2);
 center.append(toolbar,headRow,rowsBox,(()=>{const f=el('div','rb-foot');f.append(footNote);return f;})());

 // ---------- 右栗：Info 面板 ----------
 const infoBox=el('aside','rb-info');
 const info=el('div','rb-info-body');
 infoBox.append(el('div','rb-info-head','资料'),info);

 root.classList.add('rb-picker');root.append(left,center,infoBox);

 // ---------- 树 ----------
 function rebuildIndex(){
  const nodes=state.tree?.nodes||[];
  state.nodes=nodes;state.index=new Map(nodes.map(n=>[n.id,n]));state.children=new Map();
  for(const n of nodes){const p=n.parent_id&&n.parent_id!=='root'&&n.parent_id!=='0'?n.parent_id:'__root__';if(!state.children.has(p))state.children.set(p,[]);state.children.get(p).push(n);}
  for(const list of state.children.values())list.sort((a,b)=>Number(b.is_folder)-Number(a.is_folder)||(a.seq??0)-(b.seq??0)||String(a.name).localeCompare(String(b.name),'zh-Hans-CN'));
 }
 const descendants=id=>{const out=[];const walk=n=>{for(const c of state.children.get(n)||[]){out.push(c);walk(c.id);}};walk(id);return out;};
 const matches=(n,q)=>!q||String(n.display_name||n.name||'').toLocaleLowerCase().includes(q);
 function visibleList(){
  const q=state.query.trim().toLocaleLowerCase(),out=[];
  const walk=(parent,depth)=>{
   for(const n of state.children.get(parent)||[]){
    const kids=state.children.get(n.id)||[];
    const show=!q||matches(n,q)||descendants(n.id).some(d=>matches(d,q));
    if(!show)continue;
    if(state.onlyChecked&&!n.is_folder&&!state.checked.has(n.id))continue;
    if(state.onlyChecked&&n.is_folder&&!descendants(n.id).some(d=>!d.is_folder&&state.checked.has(d.id)))continue;
    out.push({node:n,depth,expandable:kids.length>0,open:state.expanded.has(n.id)||!!q});
    if((state.expanded.has(n.id)||q)&&kids.length)walk(n.id,depth+1);
   }
  };
  walk('__root__',0);return out;
 }
 function toggleFolder(id,on){for(const n of descendants(id))if(!n.is_folder){on?state.checked.add(n.id):state.checked.delete(n.id);}}
 function folderState(id){const ids=descendants(id).filter(n=>!n.is_folder).map(n=>n.id);const on=ids.filter(i=>state.checked.has(i)).length;return {on,total:ids.length};}
 function renderTree(){
  treeBox.replaceChildren();
  for(const item of visibleList()){
   const n=item.node,row=el('div','rb-node'+(n.is_folder?' rb-folder':''));
   row.style.paddingLeft=(8+item.depth*16)+'px';
   if(state.focus===n.id)row.classList.add('rb-selected');
   if(item.expandable){const caret=el('button','rb-caret',item.open?'▾':'▸');caret.type='button';caret.setAttribute('aria-label',(item.open?'收起 ':'展开 ')+n.name);caret.addEventListener('click',e=>{e.stopPropagation();item.open?state.expanded.delete(n.id):state.expanded.add(n.id);renderTree();});row.append(caret);}
   else row.append(el('span','rb-caret rb-caret-empty'));
   const box=el('input','rb-check');box.type='checkbox';
   if(n.is_folder){const f=folderState(n.id);box.checked=f.total>0&&f.on===f.total;box.indeterminate=f.on>0&&f.on<f.total;}
   else box.checked=state.checked.has(n.id);
   box.disabled=n.membership_state==='dynamic_members_not_evaluated';
   box.setAttribute('aria-label','选择 '+n.display_name);
   box.addEventListener('click',e=>e.stopPropagation());
   box.addEventListener('change',()=>{
    if(n.is_folder)toggleFolder(n.id,box.checked);
    else box.checked?state.checked.add(n.id):state.checked.delete(n.id);
    state.allLibrary=false;renderTree();requestTracks(true);emit();
   });
   row.append(box,el('span','rb-node-name'+(n.is_folder?' rb-node-folder':''),n.name||'未命名歌单'),el('span','rb-node-count',fmt(n.entries)));
   row.title=n.is_folder?('文件夹 · '+n.display_name):n.display_name+(n.membership_state==='dynamic_members_not_evaluated'?' · 智能歌单成员待解析':'');
   row.addEventListener('click',()=>{
    if(n.is_folder){state.focus=n.id;item.open?state.expanded.delete(n.id):state.expanded.add(n.id);renderTree();return;}
    // 单击 = 只看这个歌单（单选预览）；勾选框 = 加入选中集（可多选）
    state.focus=n.id;state.checked.add(n.id);state.allLibrary=false;renderTree();requestTracks(true);emit();
   });
   treeBox.append(row);
  }
  treeCount.textContent=state.checked.size?('已勾选 '+fmt(state.checked.size)+' 个歌单'):'尚未勾选歌单';
  libraryRow.replaceChildren(el('span',null,'音乐收藏（全部）'),el('span','rb-node-count',fmt(state.tree?.counts?.records)));
  libraryRow.classList.toggle('rb-selected',state.allLibrary);
  libraryRow.setAttribute('aria-pressed',String(state.allLibrary));
  downloadsRow.replaceChildren(el('span',null,'我的下载'),el('span','rb-node-count',fmt(options.localCount??0)));
  downloadsRow.classList.toggle('rb-selected',state.source==='local');
  downloadsRow.setAttribute('aria-pressed',String(state.source==='local'));
 }
 function renderChips(){for(const [key,b] of chipButtons){b.classList.toggle('rb-chip-on',state.filter===key);b.setAttribute('aria-pressed',String(state.filter===key));}}
 function renderSort(){for(const col of COLUMNS){const cell=cellMap.get(col.key);if(!cell)continue;if(col.sort)cell.classList.toggle('rb-col-active',state.sort===col.sort);cell.textContent=col.sort&&state.sort===col.sort?(col.label+' ↓'):col.label;}}

 // ---------- 列表 ----------
 const trackFilter=t=>state.filter==='incomplete'?t.state!=='ok':state.filter==='rated'?!t.rating:state.filter==='coverless'?!t.cover:state.filter==='nobpm'?!t.bpm:true;
 function visibleTracks(){
  const q=state.trackQuery.trim().toLocaleLowerCase();let list=state.tracks;
  if(state.filter!=='all')list=list.filter(trackFilter);
  if(q)list=list.filter(t=>[t.title,t.artist,t.genre,t.album,t.notes].filter(Boolean).join(' ').toLocaleLowerCase().includes(q));
  return list;
 }
 const trackSelected=t=>state.allLibrary?false:(state.includeAll?!state.uncheckedTracks.has(t.track_id):state.checkedTracks.has(t.track_id));
 function rowElement(t,index){
  const row=el('div','rb-row');row.setAttribute('role','option');row.setAttribute('aria-selected',String(trackSelected(t)));
  row.style.position='absolute';row.style.top=(index*ROW_H)+'px';row.style.height=(ROW_H-2)+'px';
  if(state.focus===t.track_id)row.classList.add('rb-focused');
  if(state.focused.has(t.track_id))row.classList.add('rb-multi');
  const box=el('input','rb-check');box.type='checkbox';box.checked=trackSelected(t);
  box.setAttribute('aria-label','选择 '+t.title);
  box.addEventListener('click',e=>e.stopPropagation());
  box.addEventListener('change',()=>{if(state.allLibrary)return;if(state.includeAll){state.includeAll=false;state.checkedTracks=new Set(state.tracks.map(x=>x.track_id));state.uncheckedTracks.forEach(id=>state.checkedTracks.delete(id));state.uncheckedTracks.clear();}box.checked?state.checkedTracks.add(t.track_id):state.checkedTracks.delete(t.track_id);renderTracks();emit();});
  const art=el('span','rb-art'+(t.cover?' rb-art-has':''),t.cover?'♪':'');
  const text=el('span','rb-row-text');text.append(el('span','rb-title',t.title||'未命名'),el('span','rb-sub',[t.artist,t.format].filter(Boolean).join(' · ')||'资料待读取'));
  const bpm=el('span','rb-bpm',t.bpm||'—');const key=el('span','rb-key','—');key.title='rekordbox 没有记录这首的调性';
  const len=el('span','rb-len',t.length||'—');
  const rate=el('span','rb-rate',stars(t.rating));rate.title=t.rating?t.rating+' 星':'尚未打星';
  const genre=el('span','rb-genre',t.genre||'—');
  const notes=el('span','rb-notes',t.notes||'—');notes.title=t.notes||'没有备注';
  const stateCell=el('span','rb-state'+(t.state==='ok'?'':' rb-state-warn'),t.state==='ok'?'正常':t.state==='missing'?'曲库找不到':'待补齐');
  row.append(box,art,text,bpm,key,len,rate,genre,notes,stateCell);
  row.addEventListener('click',event=>{
   const multi=event.ctrlKey||event.metaKey;
   if(event.shiftKey&&state.focus&&state.byId.has(state.focus)){
    const list=visibleTracks(),a=list.findIndex(x=>x.track_id===state.focus),b=list.findIndex(x=>x.track_id===t.track_id);
    if(a>=0&&b>=0)for(let i=Math.min(a,b);i<=Math.max(a,b);i++)state.focused.add(list[i].track_id);
   }else if(multi){state.focused.has(t.track_id)?state.focused.delete(t.track_id):state.focused.add(t.track_id);}
   else state.focused=new Set();
   state.focus=t.track_id;
   renderTracks();showInfo();
   if(options.onFocus)options.onFocus(t,api.state);
  });
  row.addEventListener('dblclick',()=>{if(options.onActivate)options.onActivate(t,api.state);});
  return row;
 }
 function renderTracks(){
  const list=visibleTracks();
  spacer.style.height=(list.length*ROW_H)+'px';
  const start=Math.max(0,Math.floor(rowsBox.scrollTop/ROW_H)-OVERSCAN);
  const end=Math.min(list.length,start+Math.ceil((rowsBox.clientHeight||600)/ROW_H)+OVERSCAN*2);
  windowBox.replaceChildren(...list.slice(start,end).map((t,i)=>rowElement(t,start+i)));
  const selectedNow=state.allLibrary?0:(state.includeAll?Math.max(0,state.total-state.uncheckedTracks.size):state.checkedTracks.size);
  countText.textContent=state.total?('共 '+fmt(state.total)+' 首 · 显示 '+fmt(list.length)):'没有曲目';
  scopeText.textContent=state.allLibrary?('音乐收藏 · '+fmt(state.tree?.counts?.records??state.total)+' 首'):(state.checked.size?('已勾选 '+fmt(state.checked.size)+' 个歌单 · '+fmt(state.total)+' 首'):'尚未勾选歌单');
  footNote.textContent=(state.allLibrary?'音乐收藏（全部）':state.checked.size+' 个歌单')+(selectedNow?(' · 已选 '+fmt(selectedNow)+' 首'):' · 尚未勾选曲目');
  renderSort();
 }
 function showInfo(){
  const list=[...state.focused],t=state.byId.get(state.focus);
  if(!t){info.replaceChildren(el('p','small',state.allLibrary?'在左边选一个歌单，或直接看音乐收藏的全部曲目。':'点一首曲目，这里会显示它的资料。'));return;}
  const rows=[['曲名',t.title],['艺人',t.artist||'未记录'],['专辑',t.album||'未记录'],['风格',t.genre||'未记录'],['BPM',t.bpm||'未记录'],['调',t.key_note||'rekordbox 未记录'],['时长',t.length||'未记录'],['星级',stars(t.rating)],['备注',t.notes||'没有备注'],['格式',t.format||'未记录'],['加入时间',t.added||'未记录'],['歌单',t.playlist_id?(state.index.get(t.playlist_id)?.name??''):'音乐收藏']];
  const art=el('div','rb-info-art',t.cover?'封面已在曲库':'曲库里没有封面');
  const dl=el('dl','rb-info-list');
  for(const [k,v] of rows){dl.append(el('dt',null,k),el('dd',null,String(v??'—')));}
  const note=el('p','small',list.length>1?('已选中 '+list.length+' 首（Ctrl/Shift 多选）。'):'');
  info.replaceChildren(art,dl,note);
 }
 rowsBox.addEventListener('scroll',()=>{renderTracks();if(rowsBox.scrollTop+rowsBox.clientHeight>spacer.offsetHeight-ROW_H*3)loadMore();});
 function loadMore(){if(state.loading)return;if(state.total>0&&state.loaded>=state.total)return;state.loading=true;request({playlists:state.allLibrary?[]:[...state.checked].sort(),offset:state.loaded,limit:PAGE,sort:state.sort,reason:'page'});}
 function requestTracks(reset){
  if(reset){state.tracks=[];state.byId=new Map();state.total=0;state.loaded=0;state.checkedTracks.clear();state.uncheckedTracks.clear();state.includeAll=true;state.focus=null;state.focused=new Set();rowsBox.scrollTop=0;}
  loadMore();renderTracks();showInfo();emit();
 }
 function selectLibrary(){state.allLibrary=true;state.source='library';renderTree();requestTracks(true);}
 function selectLocal(){state.source='local';state.allLibrary=false;renderTree();if(options.onLocal)options.onLocal();emit();}

 // ---------- 事件 ----------
 libraryRow.addEventListener('click',selectLibrary);
 downloadsRow.addEventListener('click',selectLocal);
 search.addEventListener('input',()=>{window.clearTimeout(search._t);search._t=window.setTimeout(()=>{state.query=search.value;renderTree();},120);});
 const everyPlaylist=fn=>{state.allLibrary=false;for(const n of state.nodes)if(!n.is_folder&&n.membership_state!=='dynamic_members_not_evaluated')fn(n);renderTree();requestTracks(true);};
 btnAll.addEventListener('click',()=>everyPlaylist(n=>state.checked.add(n.id)));
 btnInvert.addEventListener('click',()=>everyPlaylist(n=>state.checked.has(n.id)?state.checked.delete(n.id):state.checked.add(n.id)));
 btnClear.removeEventListener;btnClear.addEventListener('click',()=>{state.allLibrary=false;state.checked.clear();state.focus=null;renderTree();requestTracks(true);});
 onlyChecked.addEventListener('change',()=>{state.onlyChecked=onlyChecked.checked;renderTree();});
 trackSearch.addEventListener('input',()=>{window.clearTimeout(trackSearch._t);trackSearch._t=window.setTimeout(()=>{state.trackQuery=trackSearch.value;renderTracks();},120);});
 tAll.addEventListener('click',()=>{if(state.allLibrary)return;state.includeAll=true;state.uncheckedTracks.clear();state.checkedTracks=new Set(state.tracks.map(t=>t.track_id));renderTracks();emit();});
 tInvert.addEventListener('click',()=>{if(state.allLibrary)return;if(state.includeAll){state.includeAll=false;state.checkedTracks=new Set(state.tracks.map(t=>t.track_id));for(const id of state.uncheckedTracks)state.checkedTracks.delete(id);state.uncheckedTracks.clear();}else{const next=new Set();for(const t of state.tracks)if(!state.checkedTracks.has(t.track_id))next.add(t.track_id);state.checkedTracks=next;}renderTracks();emit();});
 tClear.addEventListener('click',()=>{if(state.allLibrary)return;state.includeAll=false;state.checkedTracks=new Set();state.uncheckedTracks.clear();renderTracks();emit();});

 const api={
  get state(){
   const playlists=state.allLibrary?[]:[...state.checked].sort();
   const selCount=state.allLibrary?0:(state.includeAll?Math.max(0,state.total-state.uncheckedTracks.size):state.checkedTracks.size);
   return {source:state.source,library:state.allLibrary,playlists,playlistCount:playlists.length,tracksTotal:state.total,tracksSelected:selCount,includeAll:state.includeAll,loaded:state.loaded,sort:state.sort,focus:state.byId.get(state.focus)??null,focused:[...state.focused]};
  },
  setTree(tree){
   state.tree=tree||null;state.expanded=new Set();rebuildIndex();
   for(const n of state.children.get('__root__')||[])if(n.is_folder)state.expanded.add(n.id);
   renderTree();renderChips();renderTracks();showInfo();emit();loadMore();
  },
  addTracks(page){
   if(!page)return;state.loading=false;
   if(!Array.isArray(page.tracks))return;
   for(const t of page.tracks)if(!state.byId.has(t.track_id)){state.byId.set(t.track_id,t);state.tracks.push(t);}
   state.total=Number(page.total)||state.tracks.length;
   state.sort=page.sort||state.sort;
   state.loaded=Math.max(state.loaded,Number(page.offset||0)+Number(page.returned??page.tracks.length));
   renderTracks();showInfo();emit();
  },
  setBusy(flag){state.loading=!!flag;},
  setLocalCount(n){options.localCount=n;renderTree();},
  selectLibrary,selectLocal,refresh(){renderTree();renderTracks();showInfo();},
  focusTrack(id){state.focus=id;renderTracks();showInfo();},
 };
 renderChips();renderTree();renderTracks();showInfo();loadMore();return api;
}
window.HUAIDJ_PICKER={create};
})();
