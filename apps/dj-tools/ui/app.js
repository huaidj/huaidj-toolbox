/* Native Rust supplies every source and result. No prototype data or timers. */
(()=>{
'use strict';
const boot=window.HUAIDJ_BOOT,$=id=>document.getElementById(id);
// 坏DJ 官方图标包 v1（E4）：统一入口按 boot.icons.slots 取图标，字节来自
// window.HUAIDJ_ICONS（构建期由交付 PNG 生成）。三个单工具窗口不带它，
// 仍用内嵌线稿，界面与之前完全一致。
const iconsPayload=()=>(window.HUAIDJ_ICONS&&typeof window.HUAIDJ_ICONS==='object')?window.HUAIDJ_ICONS:null;
const ICON_SLOTS=new Map(((boot.icons&&boot.icons.slots)||[]).map(slot=>[slot.slot,slot]));
const ICON_ACTIVE=(boot.icons&&boot.icons.active_colorway)||'selected';
function slotAsset(slot,active){const entry=ICON_SLOTS.get(slot),payload=iconsPayload();if(!entry||!payload||!payload.png)return null;
 const colorway=active?ICON_ACTIVE:entry.colorway;const byColor=payload.png[colorway]||payload.png[entry.colorway];
 const byTier=byColor?byColor[String(entry.tier)]:null;return byTier?byTier[entry.icon]||null:null;}
// 图标是装饰：一律 aria-hidden；按钮的无障碍名称仍由按钮文字与控件语义给出。
function slotIcon(slot,active){const src=slotAsset(slot,active);if(!src)return null;
 const entry=ICON_SLOTS.get(slot),span=document.createElement('span');
 span.className='nav-icon tier-'+entry.tier;span.setAttribute('aria-hidden','true');
 const img=document.createElement('img');img.src=src;img.alt='';img.width=entry.tier;img.height=entry.tier;
 span.append(img);return span;}
function decorate(button,slot,active=false){const icon=slotIcon(slot,active);if(!button||!icon)return null;
 const existing=button.querySelector(':scope>.nav-icon');if(existing)existing.remove();
 if(!button.querySelector(':scope>.btn-label')){const label=document.createElement('span');label.className='btn-label';while(button.firstChild)label.append(button.firstChild);button.append(label);}
 button.prepend(icon);return icon;}
// 带图标的按钮改文字时只改标签，别把图标一起清掉。
function setLabel(id,value){const element=$(id);const label=element.querySelector(':scope>.btn-label');if(label)label.textContent=value??'';else element.textContent=value??'';}
let view=null,route=boot.tasks[0].id,busy=false,pendingAction=null,sequence=-1,selected=new Set(),previewRequest=null,inspected=null,queueRunning=false,recentPending=false,recentOpening=false,newPreparationPending=false;
// 封面扫描/写库的真实进度（来自后端逐首事件）与停止状态；不估算、不定时。
let coverProgress=null,cancelRequested=false,readProgress=null;
// 「自动找出下载文件夹」的勾选：默认空（界面不预选），只有用户点过才算数。
let discoveryChecked=new Set();
// Unified entry: one window whose left column lists every capability. The three
// single-tool windows keep the flat task list they already shipped.
const shell=!!boot.capability_column;
// Pages that are not a working queue: an overview of a capability group, or a
// capability that is not finished yet and says so.
const capabilityPages=new Set(['audio','library','inspect','rbimport','classify','plan']);
// Q30：这三个是能干活的工作页（不是能力说明页）；页面内容由各自的渲染函数填充。
const workPages=new Set(['plan','rbimport','classify']);
const labels={convert:'开始转换',cover:'查找本地封面',localcheck:'开始检查',organize:'生成整理建议',ratings:'分析星级与备注',audit:'开始检查',reviewlist:'查看待检查清单',history:'核实保存结果'};
let organizationPlan=null,organizationChosen=new Set();
let styleAnalysis=null,styleChosen=new Map();
let manualConversionSettings={preset:'Original',sampleRate:''};
let checkLocalFiles=false,chosenPlaylists=[],playlistDraft=new Set(),playlistDraftAll=true,historicalQualityDismissed=false;
// 统一入口的启动顺序：先读曲库，再算「开始前清单」，用户开了自动载入才去查下载。
let startupPlanPending=false,autoLoadSent=false;
const libraryRoute=()=>route==='cover'||route==='audit'||route==='localcheck'&&!checkLocalFiles;
const scopeIds=s=>Array.isArray(s?.playlist_ids)?s.playlist_ids:(s?.playlist_id?[s.playlist_id]:[]);
const reportIds=r=>Array.isArray(r?.adapter_playlist_ids)?r.adapter_playlist_ids:(r?.adapter_playlist_id?[r.adapter_playlist_id]:[]);
const samePlaylists=(a,b)=>JSON.stringify([...a].sort())===JSON.stringify([...b].sort());
function scopeLabel(){if(!chosenPlaylists.length)return '全库 · 选择歌单';if(chosenPlaylists.length>1)return chosenPlaylists.length+' 个歌单 · 更改';const p=view?.library?.playlists?.find(p=>p.id===chosenPlaylists[0]);return (p?.name??'所选歌单')+' · 更改';}
let organizationConfirmRequested=false,shownOrganizationConfirmation=null,databaseWriting=false;
const pathKey=p=>String(p??'').replaceAll('/','\\').toLowerCase();
const artworks=new Map();
const targetLabels={Original:'原格式',Wav16:'WAV',Wav24:'WAV',Flac:'FLAC',Mp3:'MP3',M4a:'M4A',Aac:'AAC',Aiff16:'AIFF',Ogg:'Ogg',Opus:'Opus',Wma:'WMA',Wavpack:'WavPack',Caf:'CAF'};
const iconPaths={shield:'M10 2l7 3v5c0 4-7 8-7 8s-7-4-7-8V5ZM6 10l3 3 5-6',convert:'M4 7h14l-4-4M18 13H4l4 4',cover:'M3 3h14v14H3zM4 14l4-5 3 3 3-4 3 6M13 6h.01',localcheck:'M2 10h4l2-6 4 12 2-6h4',folder:'M2 6V4h6l2 2h8v10H2V6ZM2 7h16',file:'M5 2h7l4 4v12H5ZM12 2v5h4',records:'M3 3v5h5M3 8a7 7 0 1 1 0 5M10 5v5l3 2',settings:'M10 3l3 1 1 3 3 1v4l-3 1-1 3-3 1-3-1-1-3-3-1V8l3-1 1-3zM10 7a3 3 0 1 1 0 6 3 3 0 0 1 0-6',
 audio:'M10 3v14M6 6v8M14 6v8M2 8v4M18 8v4',library:'M3 5h14v11H3zM3 9h14M8 13h4',inspect:'M9 3a6 6 0 1 0 0 12A6 6 0 0 0 9 3ZM13.2 13.2 17 17',rbimport:'M10 3v9M6 8l4 4 4-4M4 17h12',classify:'M3 4h6v6H3zM11 4h6v6h-6zM3 12h6v6H3zM11 12h6v6h-6z',planned:'M4 4h12v12H4zM8 10h4'};
// Delivered B main mark (lime folded-tape). The same artwork ships as the EXE
// and window icon; this copy keeps the left column and the taskbar identical.
const brandMarkPaths=['M217 711 L217 452 C217 420 229 401 259 383 L564 222 C607 200 633 220 633 265 L633 476 C633 505 628 512 596 526 L256 685 C230 696 217 705 217 711 Z','M217 744 C217 727 221 718 246 712 L319 678 L633 814 L633 995 C633 1036 604 1056 572 1040 L250 890 C227 880 217 866 217 838 Z','M626 732 L626 547 C626 514 634 502 666 486 L884 400 C909 389 925 396 948 414 L1015 470 C1035 488 1038 502 1038 529 L1038 872 C1038 903 1022 923 996 936 L832 1007 L832 679 L659 764 C639 773 626 756 626 732 Z'];
function brandMark(){
 const ns='http://www.w3.org/2000/svg',svg=document.createElementNS(ns,'svg');
 svg.setAttribute('viewBox','0 0 1000 1000');svg.setAttribute('aria-hidden','true');
 const defs=document.createElementNS(ns,'defs'),gradient=document.createElementNS(ns,'linearGradient');
 gradient.setAttribute('id','brand-mark-color');gradient.setAttribute('x1','0');gradient.setAttribute('y1','0');gradient.setAttribute('x2','0.7');gradient.setAttribute('y2','1');gradient.setAttribute('gradientUnits','objectBoundingBox');
 for(const [offset,color] of [['0','#D0FF45'],['1','#BEF72D']]){const stop=document.createElementNS(ns,'stop');stop.setAttribute('offset',offset);stop.setAttribute('stop-color',color);gradient.append(stop);}
 defs.append(gradient);
 const group=document.createElementNS(ns,'g');group.setAttribute('fill','url(#brand-mark-color)');group.setAttribute('transform','translate(-72.862486576 -74.476543750) scale(0.912928265)');
 for(const path of brandMarkPaths){const shape=document.createElementNS(ns,'path');shape.setAttribute('d',path);group.append(shape);}
 svg.append(defs,group);return svg;
}
function icon(kind){const span=document.createElement('span');span.className='nav-icon';span.setAttribute('aria-hidden','true');const svg=document.createElementNS('http://www.w3.org/2000/svg','svg');svg.setAttribute('viewBox','0 0 20 20');const path=document.createElementNS(svg.namespaceURI,'path');path.setAttribute('d',iconPaths[kind]??iconPaths.file);svg.append(path);span.append(svg);return span;}
function artworkElement(row,small=false){const container=document.createElement('span');container.className=small?'detail-note':'art-placeholder';const image=artworks.get(pathKey(row.path??row.source?.path));if(image){const img=document.createElement('img');img.src=image.url;img.alt='';container.append(img);container.title='已读取图片，歌曲版本仍需核对';}else{const note=icon('file');note.querySelector('path').setAttribute('d','M8 14V4l9-2v10M8 5l9-2M8 14a3 2 0 1 1-3-2c1.7 0 3 .9 3 2ZM17 12a3 2 0 1 1-3-2c1.7 0 3 .9 3 2Z');container.append(note);container.title=typeof row.cover==='string'&&/未找到|缺少|未发现/.test(row.cover)?'缺少封面':'封面尚未读取';}container.setAttribute('aria-hidden','true');return container;}
function secondaryText(row){const q=row.quality??row.scan,duration=q?.duration_ms??row.duration_ms,parts=[row.artist];if(Number.isFinite(duration)){const secs=Math.round(duration/1000);parts.push(Math.floor(secs/60)+':'+String(secs%60).padStart(2,'0'));}if(row.conversion_failed)parts.push('未完成 · 原件保留');else if(row.converted)parts.push('已转换');else if(typeof row.cover==='string'&&/未找到|未发现|缺少/.test(row.cover))parts.push('缺少封面');else if(!row.artist)parts.push('文件资料待读取');return parts.filter(Boolean).join(' · ');}
for(const [selector,kind] of [['.source-icon','folder'],['.format-icon','file'],['.destination-icon','folder']]){const node=document.querySelector(selector);node.replaceChildren(...icon(kind).childNodes);}
for(const [id,kind] of [['records','records'],['settings','settings']])$(id).prepend(icon(kind));
// 品牌位（首页）：统一入口用交付包里的 toolbox 标记；没有交付资产时退回内嵌线稿。
function brandSlot(){const payload=iconsPayload(),mark=payload&&payload.brand?payload.brand.mark:null;if(mark){const img=document.createElement('img');img.src=mark;img.alt='坏DJ工具箱';img.width=26;img.height=26;return img;}return brandMark();}
if(shell)$('brand-mark').replaceChildren(brandSlot());
const codecLabel=c=>({unknown:'待确认',pcm_s16le:'未压缩 · 16 位',pcm_s16be:'未压缩 · 16 位',pcm_s24le:'未压缩 · 24 位',pcm_s32le:'未压缩 · 32 位',pcm_f32le:'未压缩 · 高精度',flac:'FLAC',mp3:'MP3',aac:'AAC',alac:'ALAC',opus:'Opus',vorbis:'Ogg Vorbis',wmav2:'WMA',wavpack:'WavPack'}[c]??c);
function send(action){pendingAction=action.action;if(!window.ipc?.postMessage){busy=false;$('error-block').hidden=false;$('error').hidden=false;$('error-next').hidden=true;$('error-action').hidden=true;$('error').textContent='本地服务尚未连接，处理未开始。';render();return false;}window.ipc.postMessage(JSON.stringify(action));return true;}
function text(id,value){$(id).textContent=value??'';}
// 发生了什么 + 下一步（+ 一个按钮）。后台的英文短语只进“技术详情”，不上屏。
const situations=[
 ['rekordbox_running_current_state_unknown|rekordbox_agent_running_current_state_unknown|rekordbox_named_process_running_current_state_unknown',
  'rekordbox 正在运行，这次没能读取最新的曲库。',
  '可以先看已保存的歌单资料；需要最新曲库时，结束 rekordbox 相关进程后再点“重新检测”。',
  {label:'查看已保存的记录',kind:'records'}],
 ['rekordbox_saved_snapshot_changed',
  '保存的曲库资料和当前曲库已经不一致，这次没有继续读取。',
  '点“重新检测”重新读取曲库；已保存的处理记录不会丢。',
  {label:'重新检测曲库',kind:'discover'}],
 ['source_io',
  '这次没能读到需要的音乐文件。',
  '核对文件是否还在原来的位置，或在“音乐来源”里重新检测；原文件和已有结果保留。',
  {label:'查看处理记录',kind:'records'}],
 ['untrusted_scanner_manifest_pair|backend_changed|headless_backend_changed',
  '检测组件和当前版本对不上，这次没有开始检查。',
  '重新解压完整的工具包到原来的位置，再点一次开始；原文件和已有结果保留。',
  {label:'查看处理记录',kind:'records'}],
 ['local_artwork_read_not_completed|local_artwork_read_unavailable|local_artwork_report_missing|local_artwork_report_changed|local_artwork_inspection_missing_or_ambiguous|local_artwork_not_checked_or_audio_unavailable',
  '这次没有把文件里的封面读完。',
  '回到“补全封面”可以再读一次；原文件没有被改动。',
  {label:'回到补全封面',kind:'route',page:'cover'}],
 ['ambiguous_track_identity|ambiguous_audio_path_association|artwork_entry_missing_or_ambiguous|identity_review_required|database_artwork_review_required|conflicting_artwork_images_need_review|single_cover_resume_requires_new_preview_or_restore',
  '这首音乐的身份对不上，程序不敢替你决定。',
  '在曲目详情里核对名称和版本后，再为这一首单独处理。',
  {label:'查看技术详情',kind:'details'}],
 ['audio_not_ready_for_source_binding|audio_changed_during_artwork_scan|catalogue_review_or_unavailable|high_confidence_metadata_association_recording_unknown',
  '这首音乐还没准备好，或者文件在检查途中被改动过。',
  '先放回原位置、不要在别处改动它，再重新开始这一步；原文件保留。',
  {label:'查看技术详情',kind:'details'}],
 ['cover_duration_inventory_mismatch|cover_duration_inventory_changed|cover_duration_scope_members_changed|cover_duration_other_metadata_changed|cover_duration_metadata_changed',
  '这首音乐在准备封面期间资料变了，这次没有写入。',
  '重新扫描一次这一批音乐，然后按新的清单确认；原文件和曲库保留。',
  {label:'查看技术详情',kind:'details'}],
 ['cover_duration_protected_or_history_changed',
  '这首音乐的星级、备注或历史记录发生了变化，这次没有写入。',
  '先核对 rekordbox 里的这条记录，再重新确认一次；原文件和曲库保留。',
  {label:'查看技术详情',kind:'details'}],
 ['retained_artwork_source_ambiguous|retained_artwork_audio_changed|retained_artwork_link_changed|retained_artwork_proof_changed|retained_artwork_association_changed|retained_decoded_audio_changed|retained_decoded_source_changed|changed_source_fact_rejected|source_changed',
  '保存音乐里附带的封面和现在读到的对不上，这次没有继续。',
  '重新打开这次处理记录核对一遍，确认后再生成新的副本；原文件和已做好的副本保留。',
  {label:'查看处理记录',kind:'records'}],
 ['process_snapshot_empty_or_failed|process_snapshot_failed|process_snapshot_incomplete|process_snapshot_self_missing',
  '没能确认 rekordbox 是否在运行，这次没有读取曲库。',
  '稍后再点“重新检测”；需要最新曲库时请先完整退出 rekordbox。',
  {label:'重新检测曲库',kind:'discover'}],
 ['reconcile_required|write_refused|backup_required|legacy_claim_rejected',
  '这次整理的收尾没有完成，曲库还没有改动。',
  '先点“核实保存结果”确认现状，再决定是否重做；处理记录和备份都还在。',
  {label:'查看处理记录',kind:'records'}],
 ['cancelled_before_apply',
  '已经在写入之前停下了。',
  '这次没有生成音频副本，准备记录保留；需要时再开始一次。',
  {label:'查看处理记录',kind:'records'}],
 ['actual_embedding_inspection_not_run|review_required',
  '这项还要你亲自核对一次，程序不会替你决定。',
  '在下面的清单里逐条确认后继续；原文件保持不变。',
  {label:'查看技术详情',kind:'details'}],
 ['cover_library_publication_policy_off',
  '这个版本没有打开「封面写库」开关，本次没有改动曲库。',
  '可以先看隔离副本上的结果；要写进真实曲库，需要维护者打开封面写库开关后重试。',
  {label:'查看处理记录',kind:'records'}],
 ['rekordbox_agent_running_original_write_requires_full_exit',
  '要写入曲库，需要先完全退出 rekordbox（包括后台服务 rekordboxAgent.exe）。',
  '退出 rekordbox 后重新扫描缺失封面，再点「确认写入」；本次没有改动曲库。',
  {label:'重新扫描封面',kind:'route',page:'cover'}],
 ['cover_library_target_no_longer_missing|cover_library_target_ID_CAS|cover_library_target_UUID_CAS|cover_library_target_audio_path_CAS|cover_library_audio_CAS|cover_library_image_CAS|cover_library_artwork_would_overwrite|cover_library_protected_database_fields_changed|cover_library_before_commit_CAS|cover_library_original_database_CAS',
  '曲目、图片或曲库在准备之后发生了变化，这次没有写入。',
  '重新扫描缺失封面，看到最新的对应关系后再确认写入；曲库和音乐文件保留。',
  {label:'重新扫描封面',kind:'route',page:'cover'}],
 ['任务结束 exit',
  '有音乐没有处理完。',
  '只有没做完的歌曲需要重做，已经做好的副本不会变。',
  {label:'查看未完成的音乐',kind:'records'}]
];
// Any remaining backend phrase in English snake_case stays off screen.
const backendPhrase=/(?:^|[^a-z0-9_])([a-z][a-z0-9]*(?:_[a-z0-9]+){1,})(?![a-z0-9_])/;
function situationFor(text){for(const [pattern,what,next,action] of situations){if(new RegExp(pattern).test(text))return {what,next,action};}return null;}
function nextStepText(text){
 if(/请先选择本次要处理的音乐/.test(text))return '在上面的列表里勾选要处理的音乐，右下角的按钮就会亮起。';
 if(/尚未读取曲库|请先重新检测来源|尚未保存处理记录|还没有保存的处理记录|尚未保存处理记录/.test(text))return '点“重新检测”读取曲库；已经保存的记录不会丢。';
 if(/转换设置无效|不支持这个输出格式|当前版本不支持/.test(text))return '用默认的输出格式再试一次；设置里的其它选项可以保持不动。';
 if(/这个工具不读取|请使用音频准备工具|请在曲库整理工具中|请使用全库体检工具/.test(text))return '左侧功能栏里可以切换到对应的能力页，再开始这一步。';
 return '';
}
function errorPlan(raw){
 const text=String(raw??'').trim();
 if(!text)return {what:'这一步没有完成，已有结果保留。',next:'可以再试一次；原文件和已经做好的结果不会被改动。',details:''};
 const known=situationFor(text);
 if(known)return {what:known.what,next:known.next,action:known.action,details:text};
 if(backendPhrase.test(text))return {what:'这一步没有完成，原因已经记录在技术详情里。',next:'可以再试一次这一步；原文件和已经做好的结果保留。',action:{label:'查看技术详情',kind:'details'},details:text};
 return {what:text,next:nextStepText(text),details:text};
}
function button(label,click){const b=document.createElement('button');b.textContent=label;b.addEventListener('click',click);return b;}
function coverChoices(row,report){return report?.local_index?.entries?.find(e=>e.object_ref===row.object_ref)?.candidates?.map((candidate,n)=>({candidate,n})).filter(e=>e.candidate.state==='review_required'&&e.candidate.image?.path)??[];}
function showCover(row,n){busy=true;send({action:'preview_cover',object_ref:row.object_ref,candidate:n});render();}
function coverMode(records,report){
 if(report?.cover_preparation==='preview')return 'prepared';
 if(report?.automatic_cover?.scan_sha256)return report.automatic_cover.ready>0?'complete':'scanned';
 if(report?.outputs?.length||!report?.local_index)return 'read';
 const queue=report.online_batch;
 if(queue?.resume_available)return 'resume';
 const missing=report.local_index.entries?.some(e=>{const r=report.objects?.find(r=>r.object_ref===e.object_ref);return r?.history?.excluded===false&&r.title?.trim()&&r.artist?.trim()&&!e.online_status&&!coverChoices(r,report).length;});
 return missing?'search':'read';
}
function renderCoverQueue(report,index){
 const queue=report?.online_batch,hasQueue=!!queue?.online_cover_queue;
 const missing=(index?.entries??[]).filter(r=>{const object=report?.objects?.find(o=>o.object_ref===r.object_ref);return object?.history?.excluded===false&&object.title?.trim()&&object.artist?.trim()&&!r.online_status&&!(r.candidates??[]).some(c=>c.state==='review_required');}).length;
 $('cover-batch').hidden=!index||!!report?.outputs?.length||report?.cover_preparation==='preview'||(hasQueue?!queue.resume_available:missing===0);
 $('cover-batch').disabled=busy;text('cover-batch',hasQueue?'继续查找':'联网查找缺失封面');
 $('cover-queue-status').hidden=route!=='cover'||!queue;
 if(queue){const status=queueRunning?'正在查找缺失封面。':queue.status==='running'?'上次查找已中断，可继续其余曲目。':queue.pending>0?'已保存查找进度，可继续其余曲目。':'当前范围的查找结果已保存。';text('cover-queue-status',status+' 已处理 '+queue.processed+' 首 · '+queue.ready_images+' 张图片待核对 · '+queue.pending+' 首未完成'+(queue.held?' · '+queue.held+' 首中断结果待核实':'')+'。已有结果不会重发；确认后才用于音乐。');}
 text('cancel',queueRunning?'暂停查找':'停止处理');
}

// 读取音乐来源的真实进度：只认后端发来的 `library_*` 阶段事件（打开曲库 / 读取歌单 /
// 读取曲目 / 生成清单）。数字来自后端已完成的工作项与已读到的计数，不是计时器；总数
// 不可预知（0）或只有一步时，退回后端发来的那句人话。读完（结果事件）即清空，卡片切回
// 后端回执里的真实计数（5289 首音乐 / 716 个歌单 / 36909 个歌单位置）。
// 文案与后端 `@progress|` 行的那句话同源（同一句话、同一组数字），界面不另外编数字。
function readProgressLine(){
 const p=readProgress;if(!p)return '正在读取音乐来源…';
 if(p.message)return plain(p.message);
 const n=p.current??0,m=p.total??0,label=p.label||'正在读取音乐来源';
 return m>1?label+'：'+n+' / '+m:label;
}
// 「补全封面」页的主操作区：进度条 → 扫描缺失封面 → 确认写入（写进 rekordbox 曲库）。
// 进度数字只来自后端逐首事件（coverProgress），停止时显示“正在停下第 N 项”。
function coverProgressLine(){
 const p=coverProgress;if(!p)return '';
 if(p.phase==='cover_scan_done')return '扫描完成：找到 '+(p.missing??0)+' 首缺封面。';
 const n=p.current??0,m=p.total??1,label=p.label?(' · '+plain(p.label)):'';
 if(cancelRequested)return '正在停下第 '+n+' 项；已完成的输出会保留。';
 if(p.phase==='cover_write')return '正在写进 rekordbox 曲库：'+n+' / '+m+' 首'+label;
 return '正在扫描缺失封面：'+n+' / '+m+' 首'+label;
}
function renderCoverLibraryPanel(report){
 const panel=$('cover-library-panel');const show=route==='cover';
 panel.hidden=!show;if(!show)return;
 const auto=report?.automatic_cover,items=Array.isArray(auto?.items)?auto.items:[];
 const writable=items.filter(i=>i.state==='pending').length,written=items.filter(i=>i.state==='written_to_library').length;
 const bar=$('cover-progress');
 const active=busy&&coverProgress&&['cover_scan','cover_write'].includes(coverProgress.phase);
 if(active){const m=Math.max(1,coverProgress.total||1);bar.hidden=false;bar.max=m;bar.value=Math.min(m,coverProgress.current||0);bar.setAttribute('aria-label',coverProgress.phase==='cover_write'?'封面写库进度':'封面扫描进度');$('cover-panel-badge').hidden=false;text('cover-panel-badge',(coverProgress.current||0)+' / '+m);}
 else{bar.hidden=true;bar.removeAttribute('value');bar.max=1;bar.value=0;$('cover-panel-badge').hidden=!(report?.cover_scan_summary);if(report?.cover_scan_summary)text('cover-panel-badge','缺封面 '+(report.cover_scan_summary.missing??0)+' 首');}
 const summary=report?.cover_scan_summary;
 const lastWrite=report?.cover_library_write;
 // 缺封面清单与结论来自同一个数组：屏幕上「找到 N 首缺封面」的 N 就是下面列表的条数。
 const missing=(report?.file_cover_inspection?.items??[]).filter(i=>i.state==='no_local_image').map(i=>i.object_ref);
 const objects=report?.objects??[];
 const missingList=$('cover-missing-items');
 const showMissing=!!summary&&missing.length>0;
 missingList.hidden=!showMissing;$('cover-missing-note').hidden=!showMissing;
 if(showMissing){
  $('cover-missing-note').textContent='缺封面 '+missing.length+' 首（列表 '+Math.min(missing.length,50)+' 条，可到下方曲目表核对全部）';
  missingList.replaceChildren(...missing.slice(0,50).map(ref=>{const row=objects.find(o=>o.object_ref===ref)??records.find?.(o=>o.object_ref===ref);const li=document.createElement('li');li.textContent=[(row&&(row.title??row.name))??('曲目 '+ref),row?.artist].filter(Boolean).join(' · ');return li;}));
 }
 text('cover-progress-text',active?coverProgressLine():summary?('扫描完成：找到 '+missing.length+' 首缺封面（'+(summary.already_present??0)+' 首已有封面）'+(summary.paused?'；扫描已停止，已有结果保留。':'。')):auto?plain(report?.summary_text??''):'点「扫描缺失封面」开始只读扫描：先看本地已有的封面，再按需联网查找。扫描只读，不会改动音乐或曲库。');
 $('cover-scan').disabled=busy;setLabel('cover-scan',busy&&!databaseWriting?'扫描中…（可随时停止）':'扫描缺失封面');
 const write=$('cover-write');write.disabled=busy||writable===0;
 setLabel('cover-write',writable?('确认写入 '+writable+' 首封面'):written?('已写入 '+written+' 首'):'确认写入');
 const notes=[];
 if(lastWrite)notes.push('上次写入 '+((lastWrite.written)??0)+' 首：曲库已备份并可回读核对'+(lastWrite.original_library_write?'（写的是真实曲库）':'（写在隔离副本上）')+'。');
 if(!writable)notes.push(auto?(written?'当前没有新的可写入项；重新扫描后可以再确认。':'没有可写入的曲目：先在曲目详情里确认要用的封面图片，再重新扫描。'):'扫描完成后才能确认写入。');
 if(writable&&view?.library?.source_notice)notes.push('写入曲库前请完全退出 rekordbox（包括后台服务）。');
 if(writable&&!view?.library?.source_notice)notes.push('写入前会先备份曲库，只改封面引用与封面库文件，不动你的音乐文件。');
 text('cover-write-note',notes.join(' '));
}


/* ===== Q32 · 选中集模型（全应用唯一真源） =====

   来源 = { 音乐收藏（全部） | 歌单（多选） | 我的下载（本地添加） }

   选中 = 当前来源下的曲目；屏幕上出现的每个数字都来自后端这一次真实读取。 */

const SELECTION={source:'library',playlists:[],all:true,total:0,selected:0,tracks:0,loaded:0,tree:null,note:'',action:'bring_in',downloads:false,treeKey:null,pageKey:null};
// 歌单树只自动取一次：读到了曲库就去要一次只读的歌单树，失败也不影响别的页面。
let browseRequested=false;

function libraryCounts(){return view?.browse?.tree?.counts??null;}

function selectionScopeText(){

 if(SELECTION.source!=='library')return '我的下载 · '+selected.size+' 首已勾选';

 if(SELECTION.all){const c=libraryCounts();return '音乐收藏（全部） · '+(c?.records??view?.files?.length??0)+' 首';}

 if(SELECTION.playlists.length===1){const node=SELECTION.tree?.nodes?.find(n=>n.id===SELECTION.playlists[0]);const label=node?.name??'所选歌单';return ['“'+label+'”',SELECTION.total||node?.entries||0].join(' · ')+' 首';}

 if(SELECTION.playlists.length>1)return '已勾选 '+SELECTION.playlists.length+' 个歌单 · '+(SELECTION.total||0)+' 首';

 return '尚未勾选歌单';

}

// 每个页面「三问」的答案：这是什么（范围）· 会发生什么 · 我按哪个按钮。

// 一张表算出来，界面只读它，绝不在多个分支里互相改文案。

// 单程序 · 单流程：「开始处理」= 跑整条链，用户只按一个按钮。
// 每一步都是同一套骨架（计划→确认→执行→结果→记录），只有「进曲库」要单独确认一次。
// 顺序来自 Rust 侧能力注册表（window.HUAIDJ_BOOT.capabilities），界面不再自己另立一套。
// 功能并列：每一条都能单独执行，用户自己选；一次只跑选中的那一条。
// 每一条的共同骨架是同一套流水线：计划（只读）→ 确认（按风险）→ 执行（真进度）→ 结果（含撤销）。
const ACTIONS_FALLBACK=[
 {id:'bring_in',name:'收进来',verb:'收进来',action:'adopt',risk:'新建副本',plan:'把选中的音乐收进来（解密/转换/落盘），原文件保留。'},
 {id:'cover',name:'补封面',verb:'扫描缺失封面',action:'scan_covers',risk:'写曲库',plan:'扫描缺封面的曲目；图片确认后才写进曲库（写前备份）。'},
 {id:'health',name:'查健康',verb:'检查',action:'scan_playlists',risk:'只读',plan:'只读检查音质与完整性，不改文件、不写曲库。'},
 {id:'classify',name:'音乐分类',verb:'生成建议',action:'suggestions',risk:'写曲库',plan:'只读给出风格/标签/星级/备注建议；确认后才写入，可撤销。'},
 {id:'to_library',name:'进曲库',verb:'写入曲库',action:null,risk:'写曲库',plan:'把整理好的音乐与分类歌单写进 rekordbox；写前备份、单写者、需要你确认一次。'},
];
// 内部编排表（Rust 侧能力注册表）驱动这些按钮：对象/范围/风险/进度/撤销/门都在那里声明。
function actionList(){
 const declared=Array.isArray(boot.capabilities?.capabilities)?boot.capabilities.capabilities.filter(c=>c.id!=='settings.update'):[];
 const source=declared.length?declared.map(c=>({id:c.id,name:c.name,verb:c.verb,action:c.action,risk:c.risk,plan:c.plan_text})):ACTIONS_FALLBACK;
 return source.map(s=>({...s,action:s.id==='bring_in'?'adopt':(s.action??null)}));
}
const ACTIONS=actionList();
const ACTION_RESULTS=new Map();
let actionPending=null,chainConfirming=false;

// 某一步的报告回来后记一笔，再准备下一步；失败也要留下「未完成 + 下一步」。

function chainObserve(report,error){

 if(!actionPending)return;

 const step=actionPending;actionPending=null;

 const ok=!error&&!!report;

 const detail=ok?(report.summary_text?plain(report.summary_text).slice(0,60):'这一步已完成。'):(error?('这一步没完成：'+plain(error)).slice(0,80):'这一步没有完成，已有结果保留。');

 ACTION_RESULTS.set(step,detail);

 render();

}

// 只跑用户选中的那一条功能；一条跑完不会自动跑下一条。

function chainStart(){

 const step=currentAction();

 if(!step)return;

 // 统一入口的浏览面走 Q41 协议：第一次点击出计划，第二次点击才执行。
 if(shell&&!$('browse-page')?.hidden){protocolRunPrimary();return;}

 if(step.id==='to_library'){chainConfirming=true;render();return;}

 const page=BROWSE_PAGES[route]??BROWSE_PAGES.organize;

 const command=browsePrimaryAction({...page,action:step.action});

 if(!command)return;

 actionPending=step.id;busy=true;send(command);render();

}

function chainConfirmWrite(){

 const step=CHAIN.find(s=>s.id==='to_library');

 chainConfirming=false;actionPending=step?.id??'to_library';

 busy=true;busy=true;send({action:'rb_import_plan'});render();

}

function chainSkipWrite(){chainConfirming=false;ACTION_RESULTS.set('to_library','这次先不写库；计划已经生成，随时可以从「记录」回看。');render();}
const BROWSE_PAGES={

 organize:{title:'音乐分类 · 风格',verb:'生成建议',action:'suggestions',plan:'只读给出风格建议（官方分类），不写曲库；冲突或没把握的会停下等你决定。'},

 ratings:{title:'音乐分类 · 星级与备注',verb:'生成建议',action:'analyze_organization',plan:'只读给出星级与备注建议；已有星级和备注保留，写入前先备份并可撤销。'},

 localcheck:{title:'检查音质',verb:'检查',action:'scan_playlists',plan:'只读检查：不会改动音乐文件，也不写入 rekordbox。结论用人话给出。'},

 audit:{title:'全库体检',verb:'开始体检',action:'scan_playlists',plan:'只读体检整个音乐收藏：不改文件、不写曲库，结果给已完成和未完成项。'},

 cover:{title:'补全封面',verb:'扫描缺失封面',action:'scan_covers',plan:'先扫描缺封面的曲目；找到的图片要你确认后才写进 rekordbox 曲库（写前备份）。'},

 rbimport:{title:'入库 rekordbox',verb:'生成分类歌单',action:null,plan:'先生成可审阅的写库计划（新建/复用/冲突各多少首）；只有你确认后才写库。'},

 classify:{title:'音乐分类 · 写库计划',verb:'本机分类',action:'classify_run',plan:'先在本机分类（随包模型），需要更稳的结论再联网核对；写入前只出计划。'},

 history:{title:'检查记录',verb:'查看记录',action:null,plan:'只回看以前保存的检查结果，不重新检测、不改动任何文件。'},

};

let browsePicker=null;

function pickerMount(){

 if(browsePicker)return browsePicker;



 const root=$('browse-picker');if(!root||!window.HUAIDJ_PICKER)return null;

 browsePicker=window.HUAIDJ_PICKER.create(root,{

  request:({playlists,offset,limit,sort})=>{window.setTimeout(()=>{if(busy)return;busy=true;send({action:'library_tracks',playlists,offset,limit,sort});render();},0);},

  onChange:()=>{const state=browsePicker.state;SELECTION.all=state.library;SELECTION.playlists=state.playlists;SELECTION.total=state.tracksTotal;SELECTION.selected=state.tracksSelected;SELECTION.downloads=false;renderBrowsePage();renderModeBanner();},
  onLocal:()=>{SELECTION.downloads=true;if(!busy)send({action:'discover'});},

  onTrack:()=>{},

 });

 // 供自动化验收脚本读取当前选中集（只读；不是产品功能）。

 // 供自动化验收脚本读取当前选中集与协议槽（只读；不是产品功能）。

 window.HUAIDJ_UI={get selection(){return SELECTION;},get picker(){return browsePicker;},get view(){return view;},get plan(){return activePlan();},get protocol(){return protocolState();},get readProgress(){return readProgress;},page:()=>({route,what:text('browse-what'),plan:text('browse-plan')})};

 return browsePicker;

}

// 当前选中的功能（用户自己选；默认「收进来」）。

function currentAction(){return ACTIONS.find(a=>a.id===SELECTION.action)??ACTIONS[0];}

function chainFinished(){return ACTION_RESULTS.has(SELECTION.action);}

function browsePrimaryAction(page){

 const limits=page.action==='scan_playlists'&&route==='audit'?{fresh:$('fresh').checked}:{};

 // 「收进来」= 把当前读到的这些曲目加进本次处理清单（只加文件，不动曲库）。

 if(page.step==='bring_in'){const paths=(view?.browse?.tracks?.tracks??[]).map(t=>t.path).filter(Boolean);return {action:'add_files',paths};}

 if(page.action==='suggestions')return {action:'suggestions',playlist:null,playlists:SELECTION.playlists};

 if(page.action==='analyze_organization')return {action:'analyze_organization',playlist:null,playlists:SELECTION.playlists};

 if(page.action==='scan_playlists')return {action:'scan_playlists',playlists:SELECTION.playlists,fresh:!!limits.fresh};

 if(page.action==='scan_covers')return {action:'scan_covers',playlists:SELECTION.playlists};

 if(page.action==='classify_run')return {action:'classify_run',selected:[...selected]};

 return null;

}

function renderMetadataTabs(){
 const tabs=$('metadata-tabs');if(!tabs)return;
 const show=shell&&(route==='organize'||route==='ratings');
 tabs.hidden=!show;if(!show)return;
 for(const [id,page] of [['metadata-tab-style','organize'],['metadata-tab-ratings','ratings']]){const b=$(id);if(!b)continue;b.classList.toggle('active',route===page);b.setAttribute('aria-pressed',String(route===page));b.disabled=busy;}
 text('metadata-scope',selectionScopeText());
 // 页内分栏只有一个来源：当前选中集；下面那张表也只按这个范围生成建议。
 const hint=$('metadata-tabs-note');if(hint)hint.hidden=false;
}
// 功能条：每一条都能单独执行（不是一条龙）；进度与结果由外壳统一呈现。

function renderActionBar(){

 const bar=$('browse-actions');if(!bar)return;

 const surface=$('browse-page');

 if(!surface||surface.hidden){bar.hidden=true;return;}

 bar.hidden=false;

 if(bar.dataset.built!=='1'){

  bar.dataset.built='1';

  const steps=document.createElement('div');steps.className='chain-steps';

  for(const step of ACTIONS){

   const b=button(step.name,()=>{if(busy)return;SELECTION.action=step.id;render();});

   b.className='plain chain-step';b.dataset.step=step.id;b.title=(step.plan??'')+'（风险：'+(step.risk??'')+'）';

   steps.append(b);

  }

  const barEl=document.createElement('progress');barEl.id='chain-progress';barEl.max=1;barEl.value=0;barEl.hidden=true;barEl.setAttribute('aria-label','处理进度');

  const result=document.createElement('p');result.id='chain-result';result.className='small';

  const confirm=document.createElement('div');confirm.id='chain-confirm';confirm.className='chain-confirm';confirm.hidden=true;

  const confirmText=document.createElement('p');confirmText.id='chain-confirm-text';confirmText.className='small';

  const confirmYes=button('确认写入',()=>chainConfirmWrite());confirmYes.id='chain-confirm-yes';confirmYes.className='primary';

  const confirmNo=button('先不写',()=>chainSkipWrite());confirmNo.id='chain-confirm-no';confirmNo.className='plain';

  confirm.append(confirmText,confirmYes,confirmNo);

  bar.append(steps,barEl,result,confirm);

 }

 for(const b of bar.querySelectorAll('.chain-step')){b.classList.toggle('active',SELECTION.action===b.dataset.step);b.setAttribute('aria-pressed',String(SELECTION.action===b.dataset.step));b.disabled=busy;}

 const active=currentAction(),progress=$('chain-progress');

 const list=ACTION_RESULTS.get(active.id);

 text('chain-result',list?('上次「'+active.name+'」的结果：'+list):('选中的功能：'+active.name+'（'+(active.risk??'')+'）· 还没有跑过；按下面那个按钮只跑这一条。'));

 if(progress){progress.hidden=!(busy&&actionPending);progress.max=1;progress.value=busy&&actionPending?0.5:0;}

 // 写库是全流程唯一需要单独确认的一步：一次确认 + 备份 + 单写者 + 前置检查（由外壳统一做）。

 const confirm=$('chain-confirm');

 if(confirm){

  confirm.hidden=!chainConfirming;

  if(chainConfirming){

   const records=libraryCounts()?.records??0;

   text('chain-confirm-text','要把这份音乐写进 rekordbox 吗？写前会自动备份、只让一个写者动手，并检查 rekordbox 是否已完全退出；完成后可以撤销。');

   setLabel('chain-confirm-yes','确认写入 '+(SELECTION.all?records:(SELECTION.total||0))+' 首');

  }

 }

}

// ---- Q42：把 Q41 的一套协议接到界面上（前端只读状态，令牌由后端生成与校验）----
// 规则的唯一来源是 Rust 侧的 capability_registry + action_protocol：
// 界面只负责「计划（只读）→ 确认一次 → 执行 → 结果」，不再自己发明动词与令牌。
function protocolState(){return view?.protocol??null;}
function protocolPlan(){return protocolState()?.session?.plan??null;}
function protocolEvents(){return protocolState()?.events??[];}
function selectionCount(){
 if(SELECTION.source!=='library')return selected.size;
 return SELECTION.all?(libraryCounts()?.records??view?.files?.length??0):(SELECTION.total||0);
}
function selectionPlaylists(){return SELECTION.source==='library'&&!SELECTION.all?[...(SELECTION.playlists??[])].sort():[];}
// 计划必须是为「当前这个选中集」出的那一份才算数；换了范围就得重新出计划。
function activePlan(){
 const plan=protocolPlan();if(!plan||!plan.token)return null;
 const step=currentAction();if(!step||plan.capability!==step.id)return null;
 const evidence=plan.evidence??{};
 const playlists=[...(evidence.playlists??[])].sort();
 const now=selectionPlaylists();
 if(playlists.length!==now.length||playlists.some((id,n)=>id!==now[n]))return null;
 if(Number(plan.total??-1)!==selectionCount())return null;
 return plan;
}
// 主按钮按下的那一下要发什么动作：没有计划 → 出计划（只读）；有计划 → 执行（令牌校验）。
function protocolPrimaryCommand(){
 const step=currentAction();if(!step)return null;
 const plan=activePlan();
 if(plan)return {action:'protocol_apply',plan_token:plan.token,confirmation_token:plan.confirmation_token??null};
 const source=SELECTION.source==='library'?'音乐收藏':'我的下载';
 return {action:'protocol_plan',capability:step.id,source,playlists:selectionPlaylists()};
}
// 写库/新建副本：执行前一次确认（确认卡只说决定所需的事实，不放大段教程）。
let protocolConfirming=null;
function protocolConfirmCard(){
 let card=$('protocol-confirm');
 if(card)return card;
 card=document.createElement('dialog');card.id='protocol-confirm';
 card.innerHTML='<h2 id="protocol-confirm-title">确认这一步</h2><p id="protocol-confirm-summary"></p>'
  +'<p class="small" id="protocol-confirm-note"></p>'
  +'<div class="actions"><button id="protocol-confirm-cancel" autofocus>返回</button><button id="protocol-confirm-ok" class="primary">确认</button></div>';
 document.body.append(card);
 $('protocol-confirm-cancel').addEventListener('click',()=>{protocolConfirming=null;card.close();});
 $('protocol-confirm-ok').addEventListener('click',()=>{const command=protocolConfirming;protocolConfirming=null;card.close();if(command){busy=true;send(command);render();}});
 return card;
}
function protocolRunPrimary(){
 const step=currentAction(),plan=activePlan();if(!step||busy)return;
 const command=protocolPrimaryCommand();if(!command)return;
 if(plan&&step.risk!=='只读'){
  const card=protocolConfirmCard();
  text('protocol-confirm-title',step.risk==='写曲库'?'确认写入 rekordbox':'确认开始');
  text('protocol-confirm-summary',plan.name+' · '+selectionCount()+' 首 · '+step.risk);
  text('protocol-confirm-note','写之前会自动备份、只让一个写者动手，并检查 rekordbox 是否已完全退出；做完可以撤销。只读和「查健康」不需要这一步。');
  protocolConfirming=command;card.showModal();return;
 }
 busy=true;send(command);render();
}

// ---- Q42：主按钮唯一性收到外壳一处 ----
// 旧计划页的「开始处理」在统一入口里不再承担主按钮：计划已经并进浏览面的问答条。
// 其余按钮按优先级让位，任何时刻屏幕上有且仅有一个主按钮（Q35 §6.4 / §6.10）。
const PRIMARY_ORDER=['browse-primary','primary','plan-start','overview-start','intake-load','planned-next','rbimport-plan','classify-run','cover-scan','apply-organization','confirm-plan','chain-confirm-yes'];
function enforceSinglePrimary(){
 if(!shell)return;
 if($('plan-start'))$('plan-start').hidden=true;
 const visible=id=>{const el=$(id);return !!(el&&!el.hidden&&el.offsetParent!==null);};
 const keep=PRIMARY_ORDER.find(visible);
 if(!keep)return;
 for(const id of PRIMARY_ORDER){
  if(id===keep)continue;
  const el=$(id);
  if(el&&!el.hidden)el.hidden=true;
 }
}

// ---- Q42：旧结构迁进外壳骨架（能力只允许出现在列表行内与动作面板）----
// #style-review / #organization-review / #cover-library-panel 原来是页面级整块；
// 现在搬进浏览面的「能力面板区」，跟着同一个外壳走（元素 id 不变，既有接线不动）。
function mountShellPanels(){
 if(!shell)return;
 const host=$('browse-page');if(!host)return;
 let zone=$('browse-panel');
 if(!zone){
  zone=document.createElement('div');zone.id='browse-panel';zone.className='browse-panel shell-zone';
  zone.setAttribute('aria-label','能力面板：审阅与写入');
  host.append(zone);
 }
 for(const id of ['style-review','organization-review','cover-library-panel']){
  const node=$(id);if(!node||node.parentElement===zone)continue;
  node.classList.add('shell-panel');
  zone.append(node);
 }
 // 旧整块里的主按钮降级为普通按钮：外壳只留一个主按钮（Q35 §6.4）。
 for(const id of ['cover-scan','apply-organization','classify-run','rbimport-plan','planned-next']){
  const el=$(id);if(el&&el.classList.contains('primary'))el.classList.remove('primary');
 }
}

function renderBrowsePage(report){

 renderActionBar();

 const section=$('browse-page');if(!section)return;

 const browsing=libraryRoute()||['audio','plan','rbimport','classify','history','organize','ratings'].includes(route);

 section.hidden=!browsing||!shell;

 if(section.hidden)return;

 const page=BROWSE_PAGES[route]??BROWSE_PAGES.organize;
 const chosen=currentAction();
 if(!chosen||(!page.action&&chosen.id==='metadata')){/* 记录页等只读页面不改动作 */}
 if(['organize','ratings','classify'].includes(route))SELECTION.action='metadata';
 else if(route==='cover')SELECTION.action='cover';

 // 视图里的真实数据 → 组件（只在前端缓存里放一次，不重复请求）

 const tree=view?.browse?.tree,treeKey=tree?(String(tree.catalog_sha256)+':'+(tree.nodes??[]).length+':'+(tree.counts?.playlists??0)):null;

 if(tree&&treeKey!==SELECTION.treeKey){SELECTION.treeKey=treeKey;SELECTION.tree=tree;const picker=pickerMount();if(picker)picker.setTree(tree);}

 const tracksPage=view?.browse?.tracks,tracksKey=tracksPage?[tracksPage.total,tracksPage.offset,tracksPage.returned,tracksPage.sort,(tracksPage.playlists??[]).length,(tracksPage.tracks??[]).length].join(':'):null;

 if(tracksPage&&tracksKey!==SELECTION.pageKey){SELECTION.pageKey=tracksKey;const picker=pickerMount();if(picker)picker.addTracks(tracksPage);}

 const state=browsePicker?.state;

 if(state){SELECTION.all=state.library;SELECTION.playlists=state.playlists;SELECTION.total=state.tracksTotal;SELECTION.selected=state.tracksSelected;}

 const counts=libraryCounts();

 text('browse-what',selectionScopeText()+(counts&&SELECTION.all?('（曲库共 '+(counts.playlists??0)+' 个歌单 · '+(counts.folders??0)+' 个文件夹）'):''));

 const actionNow=currentAction();
 text('browse-plan',actionNow.plan??page.plan);

 const primary=$('browse-primary');

 const step=currentAction();

 const count=SELECTION.source==='library'?(SELECTION.all?(counts?.records??0):(SELECTION.total||0)):selected.size;

 const plan=activePlan();

 // Q42：主按钮只有两种状态——① 还没有计划 →「动词 + 数量 首」（按下 = 只读出计划）；
 // ② 有计划 →「写入曲库 N 首（需确认一次）」/「执行 N 首」（按下 = 校验令牌后执行）。
 primary.hidden=!step;

 if(step){

  setLabel('browse-primary',plan?((step.risk==='写曲库'?'写入曲库 ':'执行 ')+count+' 首（需确认一次）'):((step?.verb??'开始')+' '+count+' 首'));

  primary.disabled=busy||count===0||(!plan&&step.id==='bring_in'&&!(view?.browse?.tracks?.tracks??[]).length);

 }

 const stepName=step?.name??'';

 text('browse-button-note',busy?'正在处理，可以随时停止；已完成的结果保留。':(plan?('计划已经出来了（只读）。再按一下执行这一步；换功能点左边的名字。'):('「'+stepName+'」先出计划（只读，不会改动任何东西）；写库类动作还要你确认一次。')));

}


const displayName=r=>r.name??r.title??r.path?.split(/[\\/]/).at(-1)??'未命名曲目';
const inspectKey=(r,n)=>route+':'+(r.object_ref??r.key??r.path??n);
function formatText(r){const q=r.quality??r.scan;return q?.codec?codecLabel(q.codec):(r.format_hint?r.format_hint+'（待核对）':'未检查');}
function inspectRow(key,expand=false){inspected=key;if(expand){if(!$('item-details').open)savedQueueScroll=document.querySelector('.table-wrap').scrollTop;$('item-details').open=true;}render();}
// These labels explain retained backend facts; they do not authenticate a source.
function qualityExplanation(r){const q=r.quality??r.scan;return q&&typeof q==='object'&&!Array.isArray(q)&&q.schema==='mixtape.quality-explanation.v1'?q:null;}
function qualityViewContext(r){
 const report=currentReport(),recent=report?.recent_opened;
 if(['held','retained_source_unverified','historical'].includes(r.state)||report?.imported_legacy===true||(recent&&recent.verified!==true))return 'unverified';
 const compatibility=recent?.readonly_backend_compatibility;
 return recent?.verified===true&&['authenticated_historical_localcheck_readonly','authenticated_historical_library_quality_readonly'].includes(compatibility?.mode)&&compatibility.historical_measurement===true&&compatibility.current_measurement===false?'historical':'result';
}
function qualityAudioText(r){
 const q=qualityExplanation(r),positive=v=>Number.isSafeInteger(v)&&v>0;
 const codec=q&&typeof q.codec==='string'&&q.codec&&q.codec!=='unknown'?(q.codec==='ape'?'APE':String(codecLabel(q.codec)).replace(/^未压缩.*$/,'未压缩音频')):'格式待确认';
 const rate=positive(q?.sample_rate_hz)?q.sample_rate_hz+' Hz':'采样率未知';
 const precision=positive(q?.stored_precision_bits)?q.stored_precision_bits+' 位（存储规格）':q?.encoding_family==='lossy_family'?'位深未知（有损格式没有这项规格）':'位深未知';
 const channels=positive(q?.channels)?q.channels+' 声道':'声道数未知';
 const context=qualityViewContext(r),prefix=context==='historical'?'历史音频资料 · ':context==='unverified'?'历史资料待核对 · ':'';
 return prefix+[codec,rate,precision,channels].join(' · ')+'；这些参数只说明文件本身。';
}
function qualityEvidenceText(r){
 if(r.input_error||r.conversion_failed)return stateText(r);
 const context=qualityViewContext(r);
 if(context==='unverified')return '这是上次检查的结果，本次没有重新检查文件。';
 const q=qualityExplanation(r);if(!q)return stateText(r)+'；这次只读到了文件名和基本资料，音质还没有测。';
 const prefix=context==='historical'?'上次检查的依据：':'';
 if(q.scan_status==='encrypted_unavailable')return prefix+'没有测：这首是加密歌曲，暂时解不开，看不出它是不是真无损。';
 if(q.scan_status==='unsupported')return prefix+'没有测：这个格式暂时不支持检查。';
 if(q.scan_status!=='success')return prefix+'没有测完；已经读到的资料保留，可以再测一次这首。';
 const parts=[(q.decode_status==='completed'?'文件能完整读出来':'文件没有读完')+'，'+(q.pcm_status==='completed'?'波形已经看过':'波形还没看完')];
 const facts=q.pcm_facts,level=v=>Number.isFinite(v)?v.toFixed(2)+' dB':'未知';
 if(q.pcm_status==='completed'&&facts&&typeof facts==='object'){
  const clipped=Number.isSafeInteger(facts.clipped_samples)&&facts.clipped_samples>=0?facts.clipped_samples:null;
  parts.push('最高电平 '+level(facts.peak_dbfs)+'，平均电平 '+level(facts.rms_dbfs)+'，'+(clipped===null?'音量是否超出的依据待核对':clipped>0?'有 '+clipped+' 处音量超出，播放时可能失真':'没有音量超出（满幅为 0 dB）'));
 }
 const spectrum=q.spectrum;
 if(spectrum&&typeof spectrum==='object'&&spectrum.state==='measured'){
  const limit=Number.isFinite(q.spectrum_max_seconds)&&q.spectrum_max_seconds>0?'只看前 '+q.spectrum_max_seconds+' 秒的高频':'高频只看了一部分';
  const cutoff=Number.isFinite(spectrum.strong_bandwidth_drop_hz)&&spectrum.strong_bandwidth_drop_hz>0?'，约 '+spectrum.strong_bandwidth_drop_hz+' Hz 以上基本没有声音，可能是转码、低通或母带处理':spectrum.possible_lossy_transcode_or_filtered_master===true?'，高频被截断，原因待确认':'';
  parts.push(limit+cutoff+'；这只是线索，判断不了真假无损');
 }else parts.push(spectrum?.state==='silent'?'这首基本是静音，高频看不出来':['insufficient_samples','insufficient'].includes(spectrum?.state)?'样本太少，高频看不出来':'高频依据待核对');
 parts.push('技术参数只说明文件本身，看不出它是不是正版母带');
 return prefix+parts.join('。')+'。';
}
function renderInspector(records){
 const n=records.findIndex((r,n)=>inspectKey(r,n)===inspected),r=records[n];
 $('item-details').hidden=!r;if(!r)return;
 text('item-name',displayName(r));text('item-full-name',displayName(r));text('item-artist',r.artist??'艺人未读取');
 text('item-album',[r.artist??'艺人未知',r.album??'专辑未知'].join(' / '));text('item-path',r.path??r.source?.path??'尚未取得文件位置');$('item-output-label').hidden=!r.output_path;$('item-output').hidden=!r.output_path;text('item-output',r.output_path);
 $('detail-art').replaceChildren(...artworkElement(r,true).childNodes);
 text('item-audio',qualityAudioText(r));text('item-state',qualityEvidenceText(r));
 const image=artworks.get(pathKey(r.path))??view?.image_preview,matched=(!!r.object_ref&&image?.object_ref===r.object_ref||Number.isInteger(r.key)&&image?.file_key===r.key&&pathKey(image?.source?.path)===pathKey(r.path))&&typeof image.url==='string'&&image.url.startsWith('data:image/');
 $('item-image').hidden=!matched;if(matched)$('item-image').src=image.url;else $('item-image').removeAttribute('src');
 text('item-image-note',matched?'已核验图片内容；歌曲版本仍需确认。':'暂无已核验图片；可到补全封面查找。');
}
function libraryQualityHistory(report){return report?.source_mode==='library'&&report?.recent_opened?.verified===true&&report?.recent_opened?.readonly_backend_compatibility?.mode==='authenticated_historical_library_quality_readonly';}
function currentReport(){
 const r=view?.report;if(!r)return null;
 const task=r.adapter_task,expected=route==='ratings'?'organize':route;
 if(route==='history')return r;
 if(route==='ratings'&&r.adapter_task==='organize'&&r.organization_kind!=='ratings')return null;
 if(route==='organize'&&r.organization_kind&&r.organization_kind!==route)return null;
 if(task&&task!==expected&&!(task==='filecovers'&&['convert','localcheck'].includes(route)))return null;
 // A verified completed record is read-only output, independent of the active playlist.
 if(route==='cover'&&r.recent_opened?.verified===true&&r.cover_preparation==='finished')return r;
 if(['localcheck','audit'].includes(route)&&libraryQualityHistory(r))return historicalQualityDismissed?null:r;
 if(route==='localcheck'&&(r.source_mode==='library')!==!checkLocalFiles)return null;
 if(libraryRoute()&&!samePlaylists(reportIds(r),chosenPlaylists))return null;
 if(!libraryRoute()&&!['convert','localcheck'].includes(route)&&Object.hasOwn(r,'adapter_playlist_id')&&r.adapter_playlist_id!==($('playlist').value||null))return null;
 return r;
}
function rows(){
 if(capabilityPages.has(route))return [];
 if(route==='convert'||route==='localcheck'&&checkLocalFiles){
  const report=currentReport(),results=report?.conversion_items??report?.result?.items??report?.items??[];
  return (view?.files??[]).map(f=>{const output=report?.outputs?.find(r=>pathKey(r.source?.path)===pathKey(f.path)),inputError=report?.core_preview?.inventory_errors?.find(r=>pathKey(r.path)===pathKey(f.path)),failedItem=results.find(r=>pathKey(r.source?.path)===pathKey(f.path)&&r.state!=='success');return {...f,...(route==='localcheck'?results.find(r=>pathKey(r.path??r.fact?.path)===pathKey(f.path)):{}),...(route==='convert'&&report?.adapter_task==='convert'?{conversion_failed:!!inputError||!!failedItem,input_error:inputError?.error??(failedItem?.error==='inventory_probe_failed'?failedItem.error:null)}:{ }),...(report?.adapter_task==='filecovers'?fileCoverRow(report,f):{}),...(output?{quality:output.quality,converted:true,cover:({missing_embedded:'未发现嵌入封面',retained_only_missing_embedded:'封面另存 · 未内嵌',embedded_present:'文件内已检查，软件显示待验证'}[output.cover_state]??'封面状态待核实')}:{}),key:f.key};});
 }
 const r=currentReport();
 if(route==='cover'&&r?.outputs?.length&&!r.automatic_cover)return r.outputs.map(o=>({object_ref:r.selected_cover?.object_ref,path:o.source?.path,output_path:o.output?.path,title:r.selected_cover?.title,artist:r.selected_cover?.artist,quality:o.quality,cover:'已写入副本，软件显示待验证',state:'completed'}));
 const records=r?.objects??r?.result?.items??r?.items??view?.library?.objects??[];
 const scoped=r?.worklist_scope??view?.library?.worklist_scope;
 if((libraryRoute()||libraryQualityHistory(r))&&Array.isArray(scoped?.objects)){const refs=new Set(scoped.objects.map(o=>o.object_ref));return records.filter(o=>refs.has(o.object_ref)).map(o=>{const item=r?.automatic_cover?.items?.find(i=>i.object_ref===o.object_ref),output=item?.state==='completed'?item.result?.outputs?.[0]:null;return output?{...o,output_path:output.output?.path,quality:output.quality,cover:'已写入副本，软件显示待验证',state:'completed'}:item?.state==='already_present'?{...o,cover:'已有嵌入封面 · 已跳过'}:o;});}
 return records;
}
function openPage(page){if(busy)return;if(page!==route){route=page;inspected=null;$('item-details').open=false;}render();}
function renderCapabilityColumn(){
 const column=boot.capability_column,nodes=[];
 for(const group of column.groups){
  const head=button(group.label,()=>openPage(group.page));
  head.id='cap-group-'+group.id;head.className='cap-group'+(group.page===route||group.items.some(i=>i.page===route)?' in-group':'');decorate(head,'cap.group.'+group.id,group.page===route||group.items.some(i=>i.page===route));head.title=group.purpose??'';
  nodes.push(head);
  const list=document.createElement('div');list.className='cap-items';
  const items=group.id==='organize'?[{id:'metadata',label:'音乐分类',page:'organize',hint:'风格、标签、星级、备注在同一张表里：先给建议，你逐项确认后再写入（写前备份、可撤销）。'}]:group.items;
  for(const item of items){
   const entry=button(item.label,()=>openPage(item.page));
   entry.id='cap-'+item.page;entry.className='cap-item'+(item.page===route?' active':'');decorate(entry,'cap.item.'+item.page,item.page===route);entry.title=item.hint??'';
   list.append(entry);
  }
  nodes.push(list);
 }
 const divider=document.createElement('div');divider.className='cap-divider';nodes.push(divider);
 for(const planned of column.planned){
  // 同一件事只留一条入口：和上面分组里同名的计划项不再重复显示。
  if(column.groups.some(g=>g.items.some(i=>i.label===planned.label)))continue;
  const entry=button(planned.label,()=>openPage(planned.page));
  entry.id='cap-'+planned.id;entry.className='cap-group planned'+(planned.page===route?' active':'');decorate(entry,'cap.planned.'+planned.id,planned.page===route);entry.title=planned.purpose??'';
  const badge=document.createElement('span');badge.className='cap-badge';badge.textContent=planned.badge;entry.append(badge);
  nodes.push(entry);
 }
 renderCapabilityFunctions(nodes);
 $('capability-nav').replaceChildren(...nodes);$('capability-nav').hidden=false;
}
// Q42（Q8）：左栏功能入口的名字、图标、风险都由 Rust 侧能力注册表（boot.capabilities）驱动；
// 界面不再自己另立一套名字，也不新增注册表以外的入口。点一下只切换动作面板要跑哪一条。
function renderCapabilityFunctions(nodes){
 const declared=Array.isArray(boot.capabilities?.capabilities)?boot.capabilities.capabilities.filter(c=>c.id!=='settings.update'):[];
 if(!declared.length)return;
 const head=document.createElement('div');head.className='cap-divider';head.id='cap-functions-head';head.textContent='功能';nodes.push(head);
 const list=document.createElement('div');list.className='cap-items';list.id='cap-functions';
 for(const entry of declared){
  const active=currentAction()?.id===entry.id;
  const item=document.createElement('button');
  item.id='cap-fn-'+entry.id;item.className='cap-item cap-function'+(active?' active':'');
  item.textContent=entry.name;item.title=(entry.verb??'')+' · '+entry.risk+' · '+(entry.plan_text??'');
  item.addEventListener('click',()=>{if(busy)return;SELECTION.action=entry.id;if($('browse-page')?.hidden)openPage('audio');render();});
  decorate(item,entry.icon_slot,active);
  const risk=document.createElement('span');risk.className='cap-risk';risk.textContent=entry.risk;item.append(risk);
  list.append(item);
 }
 nodes.push(list);
}
function capabilityEntry(page){
 for(const group of boot.capability_column.groups){
  if(group.page===page)return {kind:'group',group};
  for(const item of group.items)if(item.page===page)return {kind:'item',group,item};
 }
 for(const planned of boot.capability_column.planned)if(planned.page===page)return {kind:'planned',planned};
 return null;
}
function renderCapabilityPage(){
 const section=$('capability-page');
 // 「开始前清单」是能干活的工作页，不是能力说明页。
 const entry=shell&&capabilityPages.has(route)&&!workPages.has(route)?capabilityEntry(route):null;
 if(!entry){section.hidden=true;return;}
 section.hidden=false;
 // 启动页不再拦住入口：直接读曲库、直接展示真实内容与能做的事（见 renderOverview）。
 if(route==='audio'){
  text('capability-purpose','');$('capability-planned').hidden=true;$('capability-items').replaceChildren();
  text('capability-boundary','点「开始处理」之前不会改动任何文件，也不会写入 rekordbox。');
  return;
 }
 if(entry.kind==='planned'){
  const planned=entry.planned;text('capability-purpose',planned.purpose);
  $('capability-items').replaceChildren();
  const card=$('capability-planned');card.hidden=false;card.replaceChildren();
  const badge=document.createElement('span');badge.className='planned-badge';badge.textContent=planned.badge;
  const note=document.createElement('p');note.textContent=planned.planned_note;
  const boundary=document.createElement('p');boundary.className='small';boundary.textContent=planned.planned_boundary;
  const actions=document.createElement('div');actions.className='actions';
  const next=button(planned.next.label,()=>openPage(planned.next.page));next.className='primary';next.id='planned-next';
  decorate(next,'button.planned.next.'+planned.id);
  actions.append(next);card.append(badge,note,boundary,actions);
  text('capability-boundary','这一项还没有占住别的功能的进度；上面已经做好的能力现在就能用。');
  return;
 }
 const group=entry.group;text('capability-purpose',group.purpose);$('capability-planned').hidden=true;
 $('capability-items').replaceChildren(...group.items.map(item=>{
  const li=document.createElement('li'),card=document.createElement('button');card.className='capability-card';card.id='open-'+item.page;
  const name=document.createElement('strong');name.textContent=item.label;
  const hint=document.createElement('span');hint.className='small';hint.textContent=item.hint??'';
  const open=document.createElement('span');open.className='capability-open';open.textContent='打开';open.setAttribute('aria-hidden','true');
  card.append(name,hint,open);decorate(card,'card.'+item.page);card.disabled=busy;card.addEventListener('click',()=>openPage(item.page));li.append(card);return li;
 }));
 text('capability-boundary','原文件和曲库都会保留；需要改动的步骤都会先让你确认。');
}
function navigation(){
 if(shell){
  text('brand-text','坏DJ工具箱');$('brand-mark').hidden=false;
  // 底部两项沿用统一入口的短名（原「最近处理」在单工具窗口里保持不变）。
  $('records').textContent='记录';decorate($('records'),'bottom.records');
  $('settings').textContent='设置';decorate($('settings'),'bottom.settings');
  text('tool-title','全部能力');
  // 一个程序，但功能并列：入口与功能集合保持现状，用户自己选用哪一个。

  // 左栏底部固定是「记录 / 设置」；歌单树与列表在主区（外壳五区）。

  $('tasks').replaceChildren();renderCapabilityColumn();
 }else{
  text('brand-text','mixtape');$('brand-mark').hidden=true;$('capability-nav').hidden=true;
  text('tool-title',boot.title.replace(/^坏DJ工具箱\s+/,''));
  $('tasks').replaceChildren(...boot.tasks.map(t=>{const b=button(t.label,()=>{if(busy)return;route=t.id;inspected=null;$('item-details').open=false;render();});b.prepend(icon(t.id));b.id='task-'+t.id;b.className=route===t.id?'active':'';if(route===t.id)b.setAttribute('aria-current','page');b.disabled=busy;return b;}));
 }
 text('task-title',boot.tasks.find(t=>t.id===route)?.label);
}
function stateText(r){
 if(route==='ratings'&&r.energy_basis)return '相对能量已测量 · 星级不是音质结论';
 if(r.input_error)return '无法读取这首音乐，请核对文件是否完整。原件保留。';
 if(r.conversion_failed)return '转换未完成，原件保留';
 if(r.quality&&qualityViewContext(r)==='unverified')return '历史资料 · 当前来源未核验；音源真实性未知';
 if(r.quality&&qualityViewContext(r)==='historical')return '历史检查结果；音源真实性未知';
 if(r.quality&&typeof r.quality==='object'){const q=r.quality;if(q.scan_status==='encrypted_unavailable')return '未检测 · 加密歌曲暂未解码';return q.decode_status==='completed'?(r.converted?'已转换；音源真实性未知':'已测量；音源真实性未知'):q.scan_status==='unsupported'?'此格式暂不支持检查':'检查依据待核对';}if(r.converted)return '已转换；音质检查待完成';
 return ({suggested:'风格待确认',held:'未完成，原件保留',review_required:'图片待确认',no_local_image:'未找到本地封面',unavailable:'暂未完成',excluded:'已排除，保留原件',unmeasured:'未检测',historical:'历史检查，待核验',current_verified:'已测量，查看依据',unsupported:'此格式暂不支持',failed:'检查失败',completed:'已完成',cancelled:'已停止'}[r.state]??(r.history?.excluded?'已排除，保留原件':'未检查'));
}


/* ===== Q32 · 模式横幅（正常/看历史结果/继续未完成 = 横幅 + 出口，不改标题） ===== */

function renderModeBanner(report){

 const banner=$('mode-banner');if(!banner)return;

 const continuing=view?.reopened_task&&report?.recent_opened?.continuation;

 const historical=report?.recent_opened?.verified===true&&!continuing&&['localcheck','audit','history','cover'].includes(route);

 let kind=null;
 if(SELECTION.downloads)kind={label:'正在看「我的下载」',detail:'这些是你自己添加或从下载文件夹载入的文件；选择歌单可以回到曲库。',exit:'回到音乐收藏'};

 if(historical)kind={label:'正在看以前的检查结果',detail:'这次没有重新读取曲库、没有重新检测，也没有改动任何文件。',exit:'回到当前曲库'};

 else if(continuing)kind={label:'正在继续上次没做完的事',detail:'已完成的结果保留；继续处理剩下的曲目。',exit:'换一批音乐'};

 (function(){const state=view?.library?.saved_library_context?{label:'正在看保存过的歌单资料',detail:'日常曲库没有重新读取；可以回到当前曲库。',exit:'回到当前曲库'}:null;if(!kind)kind=state;})();

 banner.hidden=!kind;

 if(!kind)return;

 document.querySelector('#browse-page')?.classList.toggle('has-banner',true);

 text('mode-banner-label',kind.label);text('mode-banner-detail',kind.detail);setLabel('mode-banner-exit',kind.exit);

}


function render(){

 const workspace=document.querySelector('.workspace');workspace.dataset.route=route;
 workspace.classList.toggle('capability-mode',shell&&capabilityPages.has(route));
 const focus=document.activeElement?.id;
 renderCapabilityPage();navigation();const local=route==='convert'||route==='localcheck'&&checkLocalFiles,records=rows(),report=currentReport(),savedCoverResult=route==='cover'&&report?.recent_opened?.verified===true&&report?.cover_preparation==='finished',historicalLibrary=['localcheck','audit','history'].includes(route)&&libraryQualityHistory(report);
 text('column-format',route==='ratings'?'星级建议':route==='organize'?'风格建议':'格式');text('column-cover',route==='ratings'?'备注建议':route==='organize'?'发行来源':'封面');
 const continuing=view?.reopened_task&&report?.recent_opened?.continuation;if(route==='convert'&&continuing==='convert_incomplete'){if(report.conversion_preset)$('preset').value=report.conversion_preset;const options=report.conversion_options??{};$('device').value=options.device??'';$('sample-rate').value=options.sample_rate??'';const unfinished=new Set((report.conversion_items??[]).filter(r=>r.state!=='success').map(r=>pathKey(r.source?.path)));selected=new Set((view?.files??[]).filter(f=>unfinished.has(pathKey(f.path))).map(f=>f.key));}
 const deviceActive=!!$('device').value,deviceFormat=$('device-format-option');
 deviceFormat.hidden=!deviceActive;deviceFormat.disabled=!deviceActive;
 if(deviceActive){$('preset').value='DeviceRecommended';$('sample-rate').value='';}
 else if($('preset').value==='DeviceRecommended'){$('preset').value=manualConversionSettings.preset;$('sample-rate').value=manualConversionSettings.sampleRate;}
 else manualConversionSettings={preset:$('preset').value,sampleRate:$('sample-rate').value};
 $('add-files').hidden=!['convert','localcheck'].includes(route);$('read-file-covers').hidden=!local;$('read-file-covers').disabled=busy||selected.size===0;renderKeys(local||['localcheck','audit'].includes(route));renderFileCovers(report);$('output-settings').hidden=route!=='convert';$('cover-settings').hidden=route!=='cover';$('playlist-label').hidden=local||libraryRoute()||route==='history'||savedCoverResult;$('fresh-label').hidden=!libraryRoute()||!['localcheck','audit'].includes(route);$('select-all').hidden=!local;$('empty').hidden=records.length>0;
 $('choose-playlists').hidden=!libraryRoute()||savedCoverResult;const browsingSurface=!!shell&&!$('browse-page')?.hidden;const legacyTable=document.querySelector('.table-wrap');if(legacyTable){if(browsingSurface){$('choose-playlists').hidden=true;$('playlist-label').hidden=true;legacyTable.setAttribute('hidden','');$('music-search-label').hidden=true;$('empty').hidden=true;$('select-all').hidden=true;}else{legacyTable.removeAttribute('hidden');}

  // 浏览面上：能力不再自建整页布局（计划/确认/执行/结果都由外壳这一处说）

  const planPage=$('plan-page');if(planPage)planPage.hidden=browsingSurface;

  const footerPrimary=$('primary');if(footerPrimary&&browsingSurface)footerPrimary.hidden=true;

  if($('plan-start'))$('plan-start').hidden=browsingSurface;}$('choose-playlists').disabled=busy||!view?.library;text('choose-playlists',scopeLabel());
 $('use-library').hidden=route!=='localcheck'||!checkLocalFiles;$('use-library').disabled=busy;
 text('empty',local?'添加本次要处理的音乐，勾选后开始。':view?.library?'此歌单暂无可显示的音乐，选择其他歌单后继续。':busy?'正在只读读取曲库，完成后可选择歌单。':'未读取到曲库。可重新检测，或从最近处理打开已保存歌单。');
 const summary=view?.library?.library_summary;
 text('source-title',local?(records.length?'已添加的本地音乐':view?'添加本地音乐':'正在读取音乐来源'):summary?(view.library.saved_library_context?'rekordbox · 已保存歌单':'rekordbox · 音乐收藏'):busy?'rekordbox · 正在读取':'rekordbox · 等待读取');$('source-badge').hidden=local||!summary;text('source-badge',view?.library?.saved_library_context?'已恢复记录':'自动找到');
 $('discover').classList.toggle('needs-library',libraryRoute()&&!view?.library);
 text('source-summary',summary?'共 '+summary.records+' 首音乐、'+summary.playlists+' 个歌单。'+(local?'转换只处理已添加并勾选的音乐。':'选择歌单后，只处理当前范围。'):local?'可以直接添加本地音乐。音质和封面会在开始处理后检查。':busy?'正在只读读取资料库与歌单。尚未扫描或修改音乐。':'可重新检测，或从最近处理打开已保存歌单。尚未扫描或修改音乐。');
 if(view?.library?.saved_library_context)text('source-summary','已核对这次记录的歌单资料；保留原范围。日常资料库未重新读取，尚未联网或处理音乐。');
 if(!local&&busy&&!summary&&readProgress)text('source-summary',readProgressLine()+'。尚未扫描或修改音乐。');
 if(!local&&view?.library?.source_notice)text('source-summary',view.library.source_notice);
 if(savedCoverResult){$('source-badge').hidden=false;text('source-badge','已核验结果');}
 const historicalQuality=route==='localcheck'&&report?.recent_opened?.readonly_backend_compatibility?.mode==='authenticated_historical_localcheck_readonly';
 if(historicalQuality){$('source-badge').hidden=false;text('source-badge','历史结果');}
 if(historicalLibrary){$('source-badge').hidden=false;text('source-badge','历史结果');}
 const output=String(view?.output??''),parts=output.split(/[\\/]/).filter(Boolean);text('output-path',parts.length>2?parts[0]+' / … / '+parts.slice(-2).join(' / '):output);$('output-path').title=output;text('output-full-path',output);text('selection-count',local?selected.size+' 首已选':'当前显示 '+records.length+' 首');
 text('action-title',route==='convert'?'转换设置':route==='cover'?'封面补全':route==='localcheck'||route==='audit'?'音质检查':'本次处理');
 text('action-scope',local?'仅处理勾选的 '+selected.size+' 首音乐。':route==='history'?'回读并核对已保存的结果。':'范围：'+(libraryRoute()?scopeLabel():$('playlist').selectedOptions[0]?.textContent??'尚未读取歌单'));
 if(historicalLibrary){const count=reportIds(report).length;text('action-scope','上次范围：'+(count?count+' 个歌单':'全库')+' · '+records.length+' 首。');}
 if(route==='convert'&&$('preset').value==='Caf')text('action-scope','仅处理勾选的 '+selected.size+' 首音乐。CAF 封面另存为同目录关联文件，请一起保留；未内嵌。');
 if(route==='convert'&&continuing==='convert_incomplete')text('action-scope','只重试 '+report.conversion_remaining+' 首未完成音乐；'+(report.conversion_summary?.success??0)+' 首已完成副本保持原样。');
 const protection=document.querySelector('.protection'),protectionText=route==='convert'?'保留原文件 · 同名不覆盖':route==='cover'?'先审阅图片 · 保留原曲库':route==='ratings'?(report?.rb_write===true?'已保留备份 · 原音乐保留':'先审阅建议 · 确认后应用'):'只读检查 · 原曲库保留';protection.replaceChildren(icon('shield'),document.createTextNode(protectionText));
 const query=$('music-search').value.trim().toLocaleLowerCase();const filtered=query?records.filter(r=>[displayName(r),r.artist,r.genre,...(r.candidates??[]).map(c=>c.class_name)].join(' ').toLocaleLowerCase().includes(query)):records;
 const shown=filtered.slice(0,100);text('list-title',filtered.length>100?'本次音乐（显示前 100 首，可搜索查找其余音乐）':'本次音乐');
 $('music-search-label').hidden=['convert','cover'].includes(route)&&records.length<=12;if(route==='convert')text('list-title','待转换　'+records.length+' 首');if(route==='cover')text('list-title',report?.outputs?.length?'已补全　'+records.length+' 首':'本次音乐　'+records.length+' 首');text('selection-count',local?'已选 '+selected.size+' 首':'当前显示 '+records.length+' 首');
 if(!shown.some((r,n)=>inspectKey(r,n)===inspected))inspected=shown.length?inspectKey(shown[0],0):null;
 $('rows').replaceChildren(...shown.map((r,n)=>{
  const tr=document.createElement('tr'),cells=[],check=document.createElement('td');check.className='check';
  const key=inspectKey(r,n);tr.id='row-'+n;tr.tabIndex=0;tr.className=inspected===key?'inspected':'';tr.setAttribute('aria-label','查看 '+displayName(r)+' 的资料');tr.addEventListener('click',()=>inspectRow(key));tr.addEventListener('keydown',event=>{if(event.target===tr&&event.key==='Enter'){event.preventDefault();inspectRow(key,true);}});
  if(local){const input=document.createElement('input');input.id='file-'+(r.key??n);input.type='checkbox';input.checked=selected.has(r.key??n);input.disabled=busy||continuing==='convert_incomplete';input.setAttribute('aria-label','选择 '+displayName(r));input.addEventListener('click',event=>event.stopPropagation());input.addEventListener('change',()=>{input.checked?selected.add(r.key??n):selected.delete(r.key??n);render();});check.append(input);}cells.push(check);
  const title=document.createElement('td'),track=document.createElement('div'),art=artworkElement(r),info=document.createElement('span'),name=document.createElement('span');track.className='track-cell';info.className='track-text';name.className='name';name.textContent=displayName(r);name.title=displayName(r);info.append(name);
  const subtitle=secondaryText(r);if(subtitle){const artist=document.createElement('span');artist.className='artist';artist.textContent=subtitle;info.append(artist);}track.append(art,info);title.append(track);cells.push(title);
  const format=route==='ratings'?(r.existing_rating>0?'保留 '+ '★'.repeat(r.existing_rating):r.suggested_rating?'建议 '+ '★'.repeat(r.suggested_rating):'尚未生成建议'):route==='organize'?((r.candidates??[]).slice(0,3).map(c=>c.class_name.split('---').at(-1)).join(' · ')||'尚未生成建议'):formatText(r);
  const cover=route==='ratings'?(r.after?.Commnt??r.notes??'无新备注'):route==='organize'?(r.source_metadata_state==='recording_metadata_matched'?'发行页元数据一致；音源真实性未知':'待核实发行来源'):typeof r.cover==='string'?r.cover:r.cover_path?'已有图片引用，待核验':r.history?.state==='local_source_inspection_needed'?'待检查本地来源':'未检查';
  for(const [i,value] of [format,cover,stateText(r)].entries()){
   const td=document.createElement('td');td.textContent=value;if(i===1)td.className='cover-cell';if(i===2)td.className='state-cell';
   if(i===0&&route==='convert'){
    const flow=document.createElement('span');flow.className='format-flow';
    if(r.conversion_failed){const error=document.createElement('span');error.className='row-error';error.textContent='未完成';flow.append(error);}else{const source=document.createElement('span'),arrow=document.createElement('span'),target=document.createElement('span');source.className='format-badge';source.textContent=r.format_hint??format;source.title=r.format_verified?'已核对输入格式':'文件扩展名，编码将在转换前核对';arrow.className='format-arrow';arrow.textContent='→';target.className='format-target';target.textContent=$('device').value?'自动适配':targetLabels[$('preset').value]??'待选择';flow.append(source,arrow,target);}
    const more=button('⋯',()=>inspectRow(key,true));more.className='row-more';more.setAttribute('aria-label','查看 '+displayName(r)+' 的文件详情');more.addEventListener('click',event=>event.stopPropagation());flow.append(more);td.replaceChildren(flow);
   }
   if(i===0&&route==='cover'){
    const choices=coverChoices(r,report),flow=document.createElement('span'),badge=document.createElement('span');flow.className='format-flow cover-flow';badge.className='format-badge';badge.textContent=r.output_path?'已补全':r.history?.excluded?'已排除':choices.length?'待确认':report?.local_index?'待查找':'待检查';flow.append(badge);
    const action=button(r.output_path?'查看详情':choices.length>1?'比较图片':choices.length?'查看图片':report?.local_index?'查看线索':'查看详情',()=>{if(choices.length===1&&!r.output_path)showCover(r,choices[0].n);else inspectRow(key,true);});action.className='cover-row-action';action.disabled=busy;action.setAttribute('aria-label',action.textContent+' · '+displayName(r));action.addEventListener('click',event=>event.stopPropagation());flow.append(action);td.replaceChildren(flow);
   }cells.push(td);
  }
  tr.replaceChildren(...cells);return tr;
 }));
 renderInspector(shown);
 renderStyles(report,shown);
 renderOrganization(report);
 $('select-all').checked=!!view?.files?.length&&selected.size===view.files.length;$('select-all').indeterminate=selected.size>0&&selected.size<(view?.files?.length??0);$('select-all').disabled=busy||continuing==='convert_incomplete';
 $('primary').disabled=busy||!view||(local?selected.size===0:route==='history'?!view.report:!view.library)||(libraryRoute()&&records.length===0)||(route==='ratings'&&view?.library?.organization_updated===true);
 if(route==='ratings'&&view?.library?.organization_updated===true)text('source-summary','资料库已更新。重新检测后可生成下一次建议；本次结果和撤销入口已保留。');
 text('primary',route==='convert'?'开始转换 '+selected.size+' 首':labels[route]);if(route==='cover'||(shell&&libraryRoute()))$('primary').hidden=true;else if(!continuing)$('primary').hidden=false;$('cancel').hidden=!busy||databaseWriting;if(!busy)$('cancel').disabled=false;
 $('open-output').hidden=(!['convert','cover'].includes(route)&&report?.adapter_task!=='filecovers')||!report?.outputs?.length;$('open-output').disabled=busy;
 text('open-output',route==='cover'?'打开封面副本':'打开转换结果');
 $('scan-covers-again').hidden=true;$('scan-covers-again').disabled=busy;
 for(const id of ['add-files','pick-output','discover','playlist','preset','device','sample-rate','fresh','pick-key-file','pick-key-database','clear-key','about-update-check','about-copy-hash','about-copy-diag','about-open-notices','about-open-logs'])$(id).disabled=busy||(['preset','device','sample-rate'].includes(id)&&['convert_incomplete','convert_preview'].includes(continuing));
 $('sample-rate').disabled ||= deviceActive||['Original','Opus'].includes($('preset').value);
 text('device-note',deviceActive?'已使用设备推荐。也可直接在上方选择输出格式。':'选择设备可自动推荐兼容格式。');text('rate-note',deviceActive?'由设备兼容策略逐首决定；不升采样。':$('preset').value==='Original'?'原格式保留源编码与采样率。':$('preset').value==='Opus'?'Opus 使用 48 kHz；编码不会提升原音质。':'保持来源规格。提高采样率不会增加源信息。');
 renderRecent();
 // 「关于」页打开时跟着视图刷新（检查更新/读取程序信息的结果）。
 if($('about-notices').open)renderAbout();
 $('continue-recent').hidden=!continuing||report?.cover_preparation==='preview'||(route==='convert'&&!['convert_incomplete','convert_preview'].includes(continuing));$('continue-recent').disabled=busy;$('primary').hidden=route==='cover'||(!!continuing&&report?.recent_opened?.continuation==='convert_incomplete');
 $('new-preparation').hidden=route!=='convert'||continuing!=='convert_incomplete';$('new-preparation').disabled=busy;
 text('continue-recent',report?.recent_opened?.continuation==='convert_incomplete'?'重试未完成的音乐':report?.recent_opened?.continuation==='convert_preview'?'确认并开始转换':report?.recent_opened?.continuation==='smart_cover_completion'?'继续自动补全':report?.recent_opened?.continuation==='local_scan'?'继续未完成的检测':'继续查找本地封面');
 $('records').disabled=busy;
 $('evidence').hidden=!report;
 const index=route==='cover'?report?.local_index:null;$('cover-candidates').hidden=!index;
 if(index){text('cover-summary','核对歌曲、专辑和混音版本。候选图尚未写入音乐；确认后才创建新副本。');const items=[];for(const row of index.entries??[]){if(inspected&&inspectKey(records.find(r=>r.object_ref===row.object_ref)??{object_ref:row.object_ref},0)!==inspected)continue;const object=records.find(o=>o.object_ref===row.object_ref),title=object?.title??object?.path?.split(/[\\/]/).at(-1)??'曲目 '+row.track_id;for(const [n,c] of (row.candidates??[]).entries()){if(c.state!=='review_required'||!c.image?.path)continue;const li=document.createElement('li'),name=document.createElement('span');name.textContent=title+(c.online_source?' · '+(c.candidate?.metadata_support==='strong'?'多项信息相符，待确认':'部分信息相符，需核对版本'):'');const show=button('查看图片',()=>{busy=true;send({action:'preview_cover',object_ref:row.object_ref,candidate:n});render();});show.disabled=busy;li.append(name,show);items.push(li);}if(object?.history?.excluded===false && !row.online_status && !(row.candidates??[]).some(c=>c.state==='review_required')){const li=document.createElement('li'),name=document.createElement('span');name.textContent=title+' · 未找到本地封面';const search=button('联网查找',()=>{busy=true;send({action:'search_cover',object_ref:row.object_ref});render();});search.disabled=busy;li.append(name,search);items.push(li);}if(row.online_status==='no_confirmable_image'){const li=document.createElement('li');li.textContent=title+' · 暂未找到可确认封面，网络或匹配原因已保存';items.push(li);}}$('cover-items').replaceChildren(...items);}
 renderCoverQueue(report,index);if(route==='cover')$('cover-batch').hidden=true;
 if(view?.image_preview&&previewRequest!==view.image_preview.request_id){previewRequest=view.image_preview.request_id;$('cover-image').src=view.image_preview.url;if(!$('cover-preview').open)$('cover-preview').showModal();}
 const prepared=(route==='cover'||report?.adapter_task==='filecovers')&&report?.cover_preparation==='preview';
 $('review-cover').hidden=prepared;$('review-cover').disabled=busy||!view?.image_preview;
 $('apply-cover').hidden=!prepared;$('apply-cover').disabled=busy;
 $('close-cover').disabled=busy;
 text('cover-dialog-status',!$('error').hidden?$('error').textContent:busy?$('status').textContent:'');
 const target=report?.selected_cover??(Number.isInteger(view?.image_preview?.file_key)?records.find(r=>r.key===view.image_preview.file_key):records.find(r=>r.object_ref===view?.image_preview?.object_ref));
 text('cover-track',target?[target.title??target.name,target.artist,target.album].filter(Boolean).join(' · '):'');
 const match=view?.image_preview?.candidate_metadata;const provider={netease_public_web:'网易云音乐',qq_public_web:'QQ 音乐',theaudiodb_free_development:'TheAudioDB'}[match?.provider]??'来源待核对';
 text('cover-match',view?.image_preview?.online_source?'候选来源：'+[provider,match?.album,match?.duration_ms?Math.round(match.duration_ms/1000)+' 秒':'时长未知'].filter(Boolean).join(' · '):'');
 text('cover-preview-note',prepared?'预览已核对：仅生成这首音乐的新副本，保留原编码和原文件。软件是否显示封面仍待验证。':view?.image_preview?.online_source?'这是联网找到的候选封面。请核对歌曲、专辑和混音版本；信息相符仍不能证明原录音身份。音乐不在时可以先保存确认。':'这是本地已有图片。请核对歌曲和版本；确认后仅用于新副本，发行身份尚未验证。');
 text('review-cover',view?.image_preview?.online_source?'确认这张封面':'用这张图准备副本');
 if(['finished','artwork_saved'].includes(report?.cover_preparation)&&$('cover-preview').open)$('cover-preview').close();
 $('cover-outputs').hidden=route!=='cover'||!report?.outputs?.length;
 $('cover-output-items').replaceChildren(...(route==='cover'?report?.outputs??[]:[]).map(r=>{const li=document.createElement('li');li.textContent=r.output?.path?.split(/[\\/]/).at(-1)??'副本位置待核对';li.title=r.output?.path??'';return li;}));
 if(report)renderEvidence(report);
 renderCoverLibraryPanel(report);renderModeBanner(report);
 renderOverview();renderPlanPage();renderIntake();renderRbImport();renderClassify();renderSmartQueue(records,report);renderBrowsePage(report);
 if(route==='convert'&&report?.adapter_task==='convert'){const written=report.outputs?.length??0,failed=records.filter(r=>r.conversion_failed).length;text('impact',written?'已转换 '+written+' 首':failed?failed+' 首未完成':'本次转换 '+selected.size+' 首');}
 else if(route==='cover'){const count=report?.outputs?.length??0,ready=index?.ready_images??0;text('impact',busy?({view_library:'正在读取歌单',open_recent:'正在恢复记录',list_recent:'正在读取处理记录',discover:'正在读取曲库',preview_cover:'正在读取图片',review_cover:'正在准备副本',apply_cover:'正在创建副本',cover:'正在查找本地封面',search_cover:'正在联网查找封面',search_cover_batch:'正在联网查找封面',resume_cover_batch:'正在继续查找封面'}[pendingAction]??'正在处理封面'):count?'已补全 '+count+' 首':ready?ready+' 张封面待确认':records.length?'本次 '+records.length+' 首':'选择音乐歌单');}
 else if(route==='localcheck'&&libraryRoute()){text('impact',busy?'正在检查所选音乐':'本次 '+records.length+' 首 · 只读检查');}
 else if(report&&route!=='convert'){text('impact',report.summary_text??'处理已结束，请查看已完成和未完成项。');}
 else{text('impact',local?(route==='convert'?'本次转换 '+selected.size+' 首':'本次 '+selected.size+' 首 · 只读检查'):'按所选歌单范围处理');}
 text('boundary',route==='convert'?(report?.adapter_task==='convert'?'已保留原文件，输出结果可查看':'生成 '+selected.size+' 个新文件；转换前核对编码'):route==='cover'?(report?.outputs?.length?'副本内封面已核对；软件显图仍待验证。':'核对歌曲和版本，确认后创建新副本。'):route==='ratings'?'仅应用确认的字段 · 原音乐和 Cue 点保留 · 备份可核验':'原件、评分、备注和 Cue 点保留。');
 text('output-folder',parts.at(-1)??'尚未指定');text('output-path',parts.length>3?parts[0]+' / … / '+parts.at(-2):parts.slice(0,-1).join(' / '));text('preset-note',$('device').value?'按每首实际规格选择':({Original:'保留原编码',Wav16:'16 位 · 常用格式',Wav24:'24 位 · 常用格式',Flac:'无损压缩',Mp3:'有损副本',M4a:'AAC · 有损副本'}[$('preset').value]??'更多格式'));
 const failures=records.filter(r=>r.conversion_failed).length,missing=records.filter(r=>typeof r.cover==='string'&&/未找到|未发现|缺少/.test(r.cover)).length;
 $('queue-note').hidden=route!=='convert'||!(failures||missing);text('queue-note',failures?failures+' 首未完成，查看曲目详情后可从转换记录继续。':missing+' 首缺少封面，可在补全封面任务中查找。');
 $('conversion-progress').hidden=!['convert','cover','localcheck','audit'].includes(route)||!busy;$('conversion-progress').setAttribute('aria-label',route==='cover'?'封面处理进度':['localcheck','audit'].includes(route)?'音质检测进度':'转换进度');$('conversion-progress').removeAttribute('value');text('source-description',$('source-summary').textContent);
 if(route==='cover'){
  const mode=coverMode(records,report);text('primary',({complete:'自动补全 '+(report?.automatic_cover?.ready??0)+' 首',scanned:'扫描完成 · 暂无可自动补全项',prepared:'查看副本预览',image:'查看这首封面',compare:'比较候选封面',resume:'继续扫描封面',search:'扫描缺失封面',read:report?.outputs?.length?(savedCoverResult?'返回当前歌单':'返回封面清单'):'扫描缺失封面'}[mode]));
  if(mode==='scanned')$('primary').disabled=true;
  if(report?.automatic_cover){const auto=report.automatic_cover;text('impact',busy?'正在处理所选封面':auto.completed?'已补全 '+auto.completed+' 首':auto.ready+' 首可自动补全');text('boundary',(auto.already_present??0)+' 首已有封面已跳过 · '+(auto.needs_review??0)+' 首需核对 · '+(auto.held??0)+' 首未完成。原文件与曲库保留。');}
  text('cover-task-note',report?.outputs?.length?'已保留原编码与原文件。':index?.ready_images?'已有图片先核对，缺失曲目可直连国内目录查找。':'先恢复本地资料，缺失时可联网查找。无需原加密文件。');
 }
 if(historicalLibrary){$('choose-playlists').hidden=true;$('fresh-label').hidden=true;$('add-files').hidden=true;$('primary').hidden=false;$('primary').disabled=busy;text('primary','返回当前曲库');text('impact','上次检查 '+records.length+' 首');text('boundary','保留历史结果 · 未重新检测 · 当前曲库不变。');}
 // 只读浏览：曲库读到后自动取一次歌单树（rekordbox 的「打开就在」）。
 if(shell&&view?.library&&!view?.browse&&!busy&&!browseRequested){browseRequested=true;busy=true;send({action:'library_browse'});}
 // 我的下载 = 树上的一个来源节点：选中后主区换成你自己的文件清单（同一选择模型）。
 if(shell&&SELECTION.downloads&&!local){$('browse-page')&&($('browse-page').hidden=true);}
 // Q42：主按钮唯一性收到外壳这一处；旧结构迁进外壳骨架（列表行内 / 动作面板）。
 enforceSinglePrimary();mountShellPanels();
 if(focus){const element=$(focus);if(element&&!element.disabled&&!element.hidden)element.focus({preventScroll:true});}
}
window.huaidj={receive(event){
 if(event.sequence<=sequence)return;sequence=event.sequence;
 if(event.kind==='notice'){text('status',event.message??'');render();return;}
 // 读取阶段（还没有曲库）把落地页「音频准备」显示出来：那张卡片才是「正在读取音乐来源…」
 // 的读取卡片。数字与那句话都来自后端 `@progress|` 行；这里只做「让用户看得见」。
 if(event.kind==='progress'){busy=true;if(event.progress){coverProgress=event.progress;if(String(event.progress.phase??'').startsWith('library_')){readProgress={...event.progress,message:event.message};if(!view?.library&&route!=='audio')route='audio';}}text('status',stopText(event.message??'正在处理'));render();return;}
 if(event.kind==='ready'){busy=true;startupPlanPending=shell;send({action:'discover'});render();return;}
 busy=false;readProgress=null;queueRunning=false;databaseWriting=false;cancelRequested=false;if(event.error)organizationConfirmRequested=false;$('error').hidden=!event.error;$('error-details').hidden=!event.error;
if(event.error){const plan=errorPlan(event.error);$('error-block').hidden=false;text('error',plan.what);$('error-next').hidden=!plan.next;text('error-next',plan.next??'');text('error-raw',plan.details);const choice=$('error-action');if(plan.action){choice.hidden=false;choice.textContent=plan.action.label;choice.dataset.kind=plan.action.kind;if(plan.action.page)choice.dataset.page=plan.action.page;else delete choice.dataset.page;}else{choice.hidden=true;}}
else{$('error-block').hidden=true;$('error-next').hidden=true;$('error-action').hidden=true;}
if(event.view?.report?.adapter_task==='cover'){
 const r=event.view.report;for(const row of r.objects??[])if(row.path)artworks.delete(pathKey(row.path));if(r.selected_cover?.audio?.path)artworks.delete(pathKey(r.selected_cover.audio.path));
 for(const thumb of event.view.cover_thumbnails?.items??[])if(thumb.source_path&&thumb.url?.startsWith('data:image/'))artworks.set(pathKey(thumb.source_path),thumb);
}
if(event.view?.image_preview?.source?.path&&event.view.image_preview.url?.startsWith('data:image/'))artworks.set(pathKey(event.view.image_preview.source.path),event.view.image_preview);
if(recentOpening&&event.view?.reopened_task&&!event.error&&event.view.report?.adapter_task==='convert'){
 const options=event.view.report.conversion_options??{};
 $('device').value=options.device??'';$('sample-rate').value=options.sample_rate??'';
}
if(event.view){
 const previousFiles=new Set((view?.files??[]).map(f=>pathKey(f.path))),checkedPaths=new Set((view?.files??[]).filter(f=>selected.has(f.key)).map(f=>pathKey(f.path)));
 const added=(event.view.files??[]).filter(f=>!previousFiles.has(pathKey(f.path)));
 if(!recentOpening){selected=new Set((event.view.files??[]).filter(f=>checkedPaths.has(pathKey(f.path))||added.includes(f)).map(f=>f.key));if(added.length&&route==='localcheck')checkLocalFiles=true;}
 view=event.view;

 if(actionPending)chainObserve(currentReport(),event.error);
 if(recentOpening&&view.reopened_task&&!event.error){historicalQualityDismissed=false;const task=view.report?.adapter_task;route=view.report?.organization_kind==='ratings'?'ratings':task==='filecovers'?'convert':task;if(!boot.tasks.some(t=>t.id===route))route=boot.tasks[0].id;if(route==='localcheck')checkLocalFiles=view.report?.source_mode!=='library';selected=new Set((view.files??[]).map(f=>f.key));if(view.report?.conversion_preset&&[...$('preset').options].some(o=>o.value===view.report.conversion_preset))$('preset').value=view.report.conversion_preset;inspected=null;previewRequest=null;$('recent-tasks').close();}
 recentOpening=false;const playlist=$('playlist'),prior=playlist.value;playlist.replaceChildren(new Option('全库（保留排除项）',''),...(view.library?.playlists??[]).map(p=>{const o=new Option((p.display_name??p.name)+' · '+(p.entries===null?'成员待解析':p.entries+' 首'),p.id);o.disabled=p.membership_state==='dynamic_members_not_evaluated';return o;}));const scope=view.library?.worklist_scope;chosenPlaylists=scopeIds(scope).slice().sort();playlist.value=scope&&Object.hasOwn(scope,'playlist_id')?(scope.playlist_id??''):prior;playlist.title=playlist.selectedOptions[0]?.textContent??'本次歌单';
}
 if(recentPending){recentPending=false;if(!event.error&&!$('recent-tasks').open)$('recent-tasks').showModal();}
 if(newPreparationPending){newPreparationPending=false;if(!event.error){selected.clear();artworks.clear();inspected=null;}}
 text('status',event.error?'当前步骤未完成，已有结果保留。':'');
 // 启动链：曲库读完后立刻算清单；只有用户打开开关才会去查今天下载的音乐。
 if(!event.error&&startupPlanPending){startupPlanPending=false;busy=true;send({action:'plan'});render();return;}
 if(!event.error&&!autoLoadSent&&shell&&view?.intake?.settings?.auto_load_today){autoLoadSent=true;busy=true;send({action:'intake_load',window:'today'});render();return;}
 render();
}};
$('primary').addEventListener('click',()=>{
 if(['localcheck','audit','history'].includes(route)&&libraryQualityHistory(currentReport())){if(busy)return;if(route==='history')route=currentReport().adapter_task;historicalQualityDismissed=true;inspected=null;$('item-details').open=false;if(!view?.library){busy=true;send({action:'discover'});}render();return;}
 if(route==='cover'){
  const records=rows(),report=currentReport(),mode=coverMode(records,report),row=records.find((r,n)=>inspectKey(r,n)===inspected);
  if(mode==='prepared'){if(!$('cover-preview').open)$('cover-preview').showModal();return;}
  if(mode==='scanned')return;
  if(mode==='complete'){busy=true;send({action:'complete_covers',scan_sha256:report.automatic_cover.scan_sha256});render();return;}
  if(mode==='image'){showCover(row,coverChoices(row,report)[0].n);return;}
  if(mode==='compare'){inspectRow(inspected,true);return;}
  if(mode==='search'||mode==='resume'){busy=true;queueRunning=true;send({action:'scan_covers',playlists:chosenPlaylists.slice()});render();return;}
 }
 busy=true;const playlist=$('playlist').value||null;send(route==='convert'?{action:'convert',selected:[...selected],preset:$('device').value?'Original':$('preset').value,device:$('device').value||null,sample_rate:$('device').value||!$('sample-rate').value?null:Number($('sample-rate').value)}:route==='localcheck'&&checkLocalFiles?{action:'scan_files',selected:[...selected]}:['localcheck','audit'].includes(route)?{action:'scan_playlists',playlists:chosenPlaylists.slice(),fresh:$('fresh').checked}:route==='cover'?{action:'scan_covers',playlists:chosenPlaylists.slice()}:route==='reviewlist'?{action:'quality',playlist}:route==='history'?{action:'status'}:route==='ratings'?{action:'analyze_organization',playlist}:{action:'suggestions',playlist});render();});
$('scan-covers-again').addEventListener('click',()=>{if(busy||route!=='cover')return;busy=true;send({action:'scan_covers',playlists:chosenPlaylists.slice()});render();});
$('music-search').addEventListener('input',()=>render());
$('source-info').addEventListener('click',()=>$('source-details').showModal());$('close-source').addEventListener('click',()=>$('source-details').close());
$('discover-source').addEventListener('click',()=>{$('source-details').close();busy=true;send({action:'discover'});render();});
let savedQueueScroll=null;
$('item-details').addEventListener('toggle',()=>{if(!$('item-details').open&&savedQueueScroll!==null){document.querySelector('.table-wrap').scrollTop=savedQueueScroll;savedQueueScroll=null;}});
$('item-details').querySelector('summary').addEventListener('click',()=>{if(!$('item-details').open)savedQueueScroll=document.querySelector('.table-wrap').scrollTop;});
$('save-styles').addEventListener('click',()=>{const report=currentReport();if(route!=='organize'||!report?.analysis?.sha256||busy||!styleChosen.size)return;busy=true;send({action:'review_styles',analysis_sha256:report.analysis.sha256,accepted:[...styleChosen].map(([id,class_name])=>({id,class_name}))});render();});
$('check-style-sources').addEventListener('click',()=>{const report=currentReport();if(route!=='organize'||!report?.analysis?.sha256||busy||report.organization_stage)return;busy=true;send({action:'check_style_sources',analysis_sha256:report.analysis.sha256});render();});
function renderStyles(report,shown){
 const visible=route==='organize'&&(report?.schema==='mixtape.dj-style.v1'||report?.organization_kind==='organize')&&!!report?.analysis;$('style-review').hidden=!visible;if(!visible)return;
 const binding=JSON.stringify([report.analysis.sha256,report.decision_file?.sha256??null,report.organization_stage??null]);
 if(styleAnalysis!==binding){styleAnalysis=binding;styleChosen=new Map((report.style_decisions??[]).map(d=>[d.id,d.class_name]));}
 const editable=!report.organization_stage||['adopted','apply_preview','write_refused'].includes(report.organization_stage);
 $('check-style-sources').hidden=!!report.organization_stage;$('check-style-sources').disabled=busy||report.remaining_count>0;
 const sources=report.source_resolution;$('check-style-sources').textContent=sources?.remaining_count>0?'继续核实来源':'核实发行来源';
 text('style-source-state',sources?`${sources.metadata_matched_count??0} 首发行页元数据一致；${sources.remaining_count??0} 项待续查。国内目录结果需核对，音源真实性仍未知。`:'联网查询只发送歌曲资料，国内目录直连回退；不上传音乐或读取加密原文件。');
 $('style-source-items').replaceChildren(...(sources?.domestic??[]).filter(e=>shown.some(r=>r.id===e.id)).map(e=>{const li=document.createElement('li'),row=shown.find(r=>r.id===e.id),candidates=(e.candidates??[]).filter(c=>c.state==='metadata_review_required');li.textContent=displayName(row)+' · '+(e.status==='review_required'?candidates.length+' 条目录线索待核对':e.status==='cancelled'?'查找已停止，已有结果保留':'暂未取得可确认来源，已有结果保留')+(candidates.length?'：'+candidates.map(c=>c.title+' / '+c.artists.join(' & ')+' / '+c.album).join('；'):'');return li;}));
 $('style-choices').replaceChildren(...shown.filter(r=>r.state==='suggested').map(r=>{const li=document.createElement('li'),label=document.createElement('label'),select=document.createElement('select');label.textContent=displayName(r)+' · ';select.setAttribute('aria-label','确认 '+displayName(r)+' 的风格');select.append(new Option('暂不选择',''),...(r.candidates??[]).slice(0,5).map(c=>new Option(c.class_name.split('---').at(-1),c.class_name)));select.value=styleChosen.get(r.id)??'';select.disabled=busy||!editable;select.addEventListener('change',()=>{select.value?styleChosen.set(r.id,select.value):styleChosen.delete(r.id);render();});label.append(select);li.append(label);return li;}));
 $('save-styles').hidden=!editable;$('save-styles').disabled=busy||styleChosen.size===0;text('style-review-state',!editable?'本次选择已锁定。发行来源仍待核实；新的分类请重新分析。':report.style_decisions?.length?'已保存 '+report.style_decisions.length+' 首选择；应用前核对分类标签和新歌单。':'已选择 '+styleChosen.size+' 首。模型建议需要你确认；发行来源仍待核实。');
}
$('playlist').addEventListener('change',()=>{busy=true;send({action:'view_library',playlist:$('playlist').value||null});render();});
function renderPlaylistPicker(){
 const search=$('playlist-search').value.trim().toLocaleLowerCase(),choices=view?.library?.playlists??[];
 $('playlist-all').checked=playlistDraftAll;
 $('playlist-choices').replaceChildren(...choices.filter(p=>!search||(p.display_name??p.name??'').toLocaleLowerCase().includes(search)).map(p=>{
  const label=document.createElement('label'),input=document.createElement('input'),description=document.createElement('span'),name=document.createElement('strong'),note=document.createElement('span');
  label.className='playlist-choice';input.type='checkbox';input.dataset.playlistId=p.id;input.checked=!playlistDraftAll&&playlistDraft.has(p.id);input.disabled=p.membership_state==='dynamic_members_not_evaluated';input.setAttribute('aria-label','选择歌单 '+(p.display_name??p.name));
  name.textContent=p.display_name??p.name;note.className='small';note.textContent=input.disabled?'成员尚未解析':(p.entries??0)+' 个歌单位置';description.append(name,note);label.append(input,description);
  input.addEventListener('change',()=>{playlistDraftAll=false;input.checked?playlistDraft.add(p.id):playlistDraft.delete(p.id);renderPlaylistPicker();});return label;
 }));
 text('playlist-selection-note',playlistDraftAll?'将检查全库，保留已有排除项。':playlistDraft.size?'已选择 '+playlistDraft.size+' 个歌单，重复音乐只处理一次。':'请至少选择一个歌单，或明确选择全库。');
 $('apply-playlists').disabled=busy||!playlistDraftAll&&!playlistDraft.size;
}
$('choose-playlists').addEventListener('click',()=>{if(busy||!view?.library)return;playlistDraft=new Set(chosenPlaylists);playlistDraftAll=!chosenPlaylists.length;$('playlist-search').value='';renderPlaylistPicker();$('playlist-picker').showModal();$('playlist-search').focus();});
$('playlist-search').addEventListener('input',renderPlaylistPicker);
$('playlist-all').addEventListener('change',()=>{playlistDraftAll=$('playlist-all').checked;if(playlistDraftAll)playlistDraft.clear();renderPlaylistPicker();});
$('close-playlists').addEventListener('click',()=>$('playlist-picker').close());
$('apply-playlists').addEventListener('click',()=>{if(busy||!playlistDraftAll&&!playlistDraft.size)return;const playlists=playlistDraftAll?[]:[...playlistDraft].sort();$('playlist-picker').close();if(samePlaylists(playlists,chosenPlaylists))return;busy=true;inspected=null;$('item-details').open=false;send({action:'view_playlists',playlists});render();});
$('use-library').addEventListener('click',()=>{if(busy)return;checkLocalFiles=false;if(!view?.library){busy=true;send({action:'discover'});}render();});
$('cover-batch').addEventListener('click',()=>{const report=currentReport();if(!report?.local_index)return;busy=true;queueRunning=true;send({action:report.online_batch?.online_cover_queue?'resume_cover_batch':'search_cover_batch'});render();});
// 面板上的两个主按钮：扫描（只读、带真实进度、可停止）与确认写入（写前备份+回读）。
$('cover-scan').addEventListener('click',()=>{if(busy)return;coverProgress=null;cancelRequested=false;busy=true;queueRunning=true;send({action:'scan_covers',playlists:chosenPlaylists.slice()});render();});
$('cover-write').addEventListener('click',()=>{const report=currentReport();if(busy||!report?.automatic_cover||report.cover_preparation==='preview')return;coverProgress=null;cancelRequested=false;busy=true;send({action:'cover_library_write',scan_sha256:report.automatic_cover.scan_sha256});render();});
$('add-files').addEventListener('click',()=>send({action:'pick_files'}));$('pick-output').addEventListener('click',()=>send({action:'pick_output'}));
$('discover').addEventListener('click',()=>{busy=true;send({action:'discover'});render();});
// 停止必须瞬时可见：同一帧里就把状态换成“正在停下第 N 项”，后端确认后由结果事件收尾。
function stopText(message){
 if(!cancelRequested)return message;
 const n=coverProgress?.current??0;
 return n>0?('正在停下第 '+n+' 项；已完成的输出会保留。'):'正在停下；已完成的输出会保留。';
}
$('cancel').addEventListener('click',()=>{cancelRequested=true;text('status',stopText(''));$('cancel').disabled=true;render();send({action:'cancel'});});
$('records').addEventListener('click',()=>{recentPending=true;busy=true;send({action:'list_recent'});render();});
// One button next to a problem: reads a record, re-reads the library, or opens
// the technical fold. Nothing here starts conversion, scanning or a write.
$('error-action').addEventListener('click',()=>{const choice=$('error-action'),kind=choice.dataset.kind;if(kind==='records'){$('records').click();return;}if(kind==='discover'){$('discover').click();return;}if(kind==='route'&&choice.dataset.page){openPage(choice.dataset.page);return;}$('error-details').open=true;});
$('close-recent').addEventListener('click',()=>$('recent-tasks').close());
$('continue-recent').addEventListener('click',()=>{busy=true;send({action:'continue_recent'});render();});
$('new-preparation').addEventListener('click',()=>{busy=true;newPreparationPending=true;$('item-details').open=false;send({action:'new_preparation'});render();});
$('settings').addEventListener('click',()=>$('app-settings').showModal());$('close-settings').addEventListener('click',()=>$('app-settings').close());
$('about').addEventListener('click',()=>{
 if($('app-settings').open)$('app-settings').close();
 const legal=boot.legal??{};
 text('about-version',legal.version?'版本 '+legal.version:'');text('about-copyright',legal.copyright);
 text('about-license',legal.license);text('about-terms',legal.terms);text('about-notice',legal.notice);text('about-third-party',legal.third_party);
 text('about-release',legal.public_release===false?'当前为本地候选版，GitHub 公开发布仍在准备中。':'');
 renderAbout();
 if(!$('about-notices').open)$('about-notices').showModal();
 // 运行期字段（程序文件校验值、日志位置、脱敏诊断）只读一次，缓存在视图里。
 if(shell&&boot.about&&!view?.about&&!busy)send({action:'about'});
});
$('close-about').addEventListener('click',()=>$('about-notices').close());
// 「关于」页：静态部分来自 boot.about（版本/构建指纹/资源版本/更新源），
// 运行期部分来自 about 动作（程序文件校验值、日志位置、脱敏诊断）。
function renderAbout(){
 const staticAbout=boot.about,section=$('about-runtime');
 const visible=!!(shell&&staticAbout);section.hidden=!visible;if(!visible)return;
 const build=staticAbout.build??{},resources=staticAbout.resources??{},runtime=view?.about??null;
 text('about-build','构建：git '+(build.git_short??'未知')+' · 构建时间 '+(build.built_at??'未知')+' · '+(build.profile??'未知')+' / '+(build.target??'未知'));
 text('about-exe',runtime?('程序文件：'+runtime.exe.name+'（'+Number(runtime.exe.bytes).toLocaleString('zh-CN')+' 字节）· 校验值 '+String(runtime.exe.sha256).slice(0,12)+'…'+(runtime.exe.path_display?' · 位置 '+runtime.exe.path_display:'')):'正在读取程序文件信息…');
 text('about-resources','资源版本：分类模型 '+(resources.style_model??'未知')+' · 词表 '+(resources.style_labels??'未知')+' · 扫描器 '+(resources.scanner??'未知'));
 const payload=iconsPayload(),brand=$('about-brand'),lockup=payload&&payload.brand?payload.brand.lockup:null;
 if(lockup){brand.src=lockup;brand.hidden=false;}else brand.hidden=true;
 renderAboutUpdate();
}
const updateStatusLabel={update_available:'发现新版本',already_up_to_date:'已是最新版本',not_configured:'离线安装',refused:'已拒绝',version_unreadable:'版本号无法解析'};
function renderAboutUpdate(){
 const configured=(boot.about?.updates?.source??'not_configured')!=='not_configured';
 text('about-update-source',configured?'已指定本地更新源（本机目录或 U 盘里的更新包）。':'当前版本为离线安装，更新源未配置：本机不会联网检查。如需更新，可把官方更新包放到本机目录，再在设置里指定它。');
 const state=view?.update_status??null;
 if(!state){text('about-update-state','还没有检查过。点「检查更新」只做一次只读检查；本工具不会自动下载、也不会自动安装，发现新版本同样要你再次确认。');return;}
 const label=updateStatusLabel[state.status]??'检查结果';
 text('about-update-state','【'+label+'】'+plain(state.message_zh??'')+'（检查时间 '+(state.checked_at??'未知')+'；没有发起任何网络请求。）');
}
// 复制：先走剪贴板接口，不行再用旧的选择命令；都不行时把原文显示出来手动复制。
async function copyText(value){try{await navigator.clipboard.writeText(value);return true;}catch(error){}
 try{const area=document.createElement('textarea');area.value=value;area.setAttribute('readonly','');area.style.position='fixed';area.style.left='-2000px';document.body.append(area);area.select();const ok=document.execCommand('copy');area.remove();return ok;}catch(error){return false;}}
async function copyAboutText(value,okMessage){
 const state=$('about-diagnostic-state'),fallback=$('about-diagnostic-text');
 if(!value){state.textContent='现在没有可复制的内容；先点一次上面的按钮读取信息。';return;}
 const done=await copyText(value);
 if(done){state.textContent=okMessage;fallback.hidden=true;fallback.textContent='';}
 else{state.textContent='系统不允许写入剪贴板；完整内容已显示在下面，可以手动选中复制。';fallback.textContent=value;fallback.hidden=false;}
}
$('about-update-check').addEventListener('click',()=>{if(busy||!shell)return;busy=true;send({action:'check_updates'});render();});
$('about-copy-hash').addEventListener('click',()=>copyAboutText(view?.about?.exe?.sha256,'完整校验值已复制。'));
$('about-copy-diag').addEventListener('click',()=>copyAboutText(view?.about?.diagnostics,'诊断信息已复制。'));
$('about-open-notices').addEventListener('click',()=>send({action:'open_notices'}));
$('about-open-logs').addEventListener('click',()=>send({action:'open_logs'}));
$('close-cover').addEventListener('click',()=>$('cover-preview').close());
$('review-cover').addEventListener('click',()=>{if(!view?.image_preview)return;busy=true;send({action:Number.isInteger(view.image_preview.file_key)?'review_file_cover':'review_cover',request_id:view.image_preview.request_id});render();});
$('apply-cover').addEventListener('click',()=>{const report=currentReport();if(report?.cover_preparation!=='preview')return;busy=true;send({action:report.adapter_task==='filecovers'?'apply_file_cover':'apply_cover',preview_sha256:report.preview_sha256});render();});
$('cover-preview').addEventListener('cancel',event=>{if(busy)event.preventDefault();});
$('open-output').addEventListener('click',()=>send({action:'open_results'}));
$('select-all').addEventListener('change',()=>{selected=$('select-all').checked?new Set((view?.files??[]).map(f=>f.key)):new Set();render();});
$('preset').addEventListener('change',()=>{
 if($('preset').value==='DeviceRecommended'){render();return;}
 if($('device').value){$('device').value='';$('sample-rate').value=manualConversionSettings.sampleRate;}
 if($('preset').value==='Original')$('sample-rate').value='';
 if($('preset').value==='Opus')$('sample-rate').value='48000';
 manualConversionSettings={preset:$('preset').value,sampleRate:$('sample-rate').value};render();
});
$('device').addEventListener('change',()=>{
 if($('device').value){if($('preset').value!=='DeviceRecommended')manualConversionSettings={preset:$('preset').value,sampleRate:$('sample-rate').value};$('preset').value='DeviceRecommended';$('sample-rate').value='';}
 else{$('preset').value=manualConversionSettings.preset;$('sample-rate').value=manualConversionSettings.sampleRate;}
 render();
});
$('sample-rate').addEventListener('change',()=>render());

function organizationKey(f){return JSON.stringify([f.id,f.field]);}
function renderOrganization(report){
 const classification=route==='organize'&&report?.organization_kind==='organize';
 const visible=((route==='ratings'&&report?.organization_kind==='ratings')||classification)&&!!report?.plan_sha256;
 $('organization-review').hidden=!visible;if(!visible)return;
 text('organization-review-title',classification?'应用已确认的风格':'星级与备注建议');
 text('organization-review-intro',classification?'添加曲风标签并创建新分类歌单，原 Genre、人工标签和原歌单保留。发行来源仍待核实。':'星级表示本次音乐的相对能量，不代表音质。已有人工星级保留；勾选想保存的字段。');
 $('organization-fields').hidden=classification;
 if(organizationPlan!==report.plan_sha256){organizationPlan=report.plan_sha256;organizationChosen=new Set((report.accepted_fields??[]).map(organizationKey));}
 const value=(field,v)=>field==='Rating'?(v?'★'.repeat(Number(v)):'未打星'):(v||'无备注');
 $('organization-fields').replaceChildren(...(report.review_fields??[]).map((f,n)=>{
  const li=document.createElement('li'),label=document.createElement('label'),input=document.createElement('input'),description=document.createElement('span');
  input.type='checkbox';input.id='organization-field-'+n;input.checked=organizationChosen.has(organizationKey(f));input.disabled=busy||!['preview','adopted','apply_preview','write_refused'].includes(report.organization_stage);
  description.textContent=(f.title??'未命名音乐')+' · '+(f.field==='Rating'?'星级':'备注')+'：'+value(f.field,f.before)+' → '+value(f.field,f.after);
  input.addEventListener('change',()=>{input.checked?organizationChosen.add(organizationKey(f)):organizationChosen.delete(organizationKey(f));render();});
  label.append(input,description);li.append(label);return li;
 }));
 const stage=report.organization_stage;
 text('organization-review-state',({adopted:'已保存你的选择。曲库未修改；应用前还会核对和确认。',apply_preview:'应用范围已核对，确认前曲库未修改。',applied:'已应用选定建议，备份和回读通过。可以撤销本次整理。',restore_preview:'撤销范围已核对，确认后恢复本次整理前的版本。',restored:'本次整理已撤销；恢复结果和保留版本已核对。',write_refused:'上次应用未提交，曲库和歌单已核对未变。解除占用后可重新预览。',reconcile_required:'操作尚未收口，处理记录与备份保留。请先核对，勿重复应用。'})[stage]??'建议仅供审阅，勾选后才保存。');
 const accepted=new Set((report.accepted_fields??[]).map(organizationKey)),changed=classification?styleChosen.size!==(report.style_decisions??[]).length||(report.style_decisions??[]).some(d=>styleChosen.get(d.id)!==d.class_name):accepted.size!==organizationChosen.size||[...accepted].some(k=>!organizationChosen.has(k));
 $('save-organization').hidden=classification||!['preview','adopted','apply_preview','write_refused'].includes(stage);$('save-organization').disabled=busy||organizationChosen.size===0;
 $('apply-organization').hidden=!['adopted','apply_preview','write_refused'].includes(stage);$('apply-organization').disabled=busy||changed;
 $('restore-organization').hidden=!['applied','restore_preview'].includes(stage);$('restore-organization').disabled=busy;
 if(organizationConfirmRequested&&!busy&&['apply_preview','restore_preview'].includes(stage)&&report.confirmation_sha256){
  organizationConfirmRequested=false;shownOrganizationConfirmation=report.confirmation_sha256;
  const d=report.confirmation,restore=d.operation==='restore';
  text('organization-confirm-title',restore?'撤销本次整理？':'应用这次整理建议？');
  text('organization-confirm-scope',classification?d.tracks+' 首音乐 · '+d.fields+' 个确认风格 · '+d.classification_playlists+' 个新分类歌单':d.tracks+' 首音乐 · '+d.fields+' 个选定字段');
  text('organization-confirm-note',restore?'将恢复本次整理前的资料库和歌单，并保留目前版本。有后续变化会停止撤销。'+(d.prior_restore_journals?.files?.length?'上次撤销记录已核验，会另存保留。':''):classification?'仅添加你已确认的曲风标签和新分类歌单，先保存备份；原 Genre、人工标签、备注、星级和 Cue 点保留。发行来源尚未核实。请关闭 rekordbox。':'仅写入你已选定的星级与备注，先保存备份；原音乐和 Cue 点保留。请关闭 rekordbox。');
  text('organization-confirm-database',d.database?.path??'');text('confirm-organization',restore?'确认撤销':'确认应用');
  if(!$('organization-confirmation').open)$('organization-confirmation').showModal();
 }
}
$('save-organization').addEventListener('click',()=>{
 const report=currentReport();if(route!=='ratings'||!report?.plan_sha256)return;
 const accepted=(report.review_fields??[]).filter(f=>organizationChosen.has(organizationKey(f))).map(f=>({id:f.id,field:f.field}));
 if(!accepted.length)return;busy=true;send({action:'review_organization',plan_sha256:report.plan_sha256,accepted});render();
});
function prepareOrganizationConfirmation(operation){
 const report=currentReport();if(!['ratings','organize'].includes(route)||busy||!report)return;
 organizationConfirmRequested=true;busy=true;send(operation==='apply'?{action:'preview_organization_apply',adopted_plan_sha256:report.adopted_plan_sha256}:{action:'preview_organization_restore'});render();
}
$('apply-organization').addEventListener('click',()=>prepareOrganizationConfirmation('apply'));
$('restore-organization').addEventListener('click',()=>prepareOrganizationConfirmation('restore'));
$('close-organization-confirm').addEventListener('click',()=>$('organization-confirmation').close());
$('confirm-organization').addEventListener('click',()=>{
 const report=currentReport();if(busy||!report?.confirmation_sha256||shownOrganizationConfirmation!==report.confirmation_sha256||!['apply_preview','restore_preview'].includes(report.organization_stage))return;
 const restore=report.confirmation.operation==='restore';$('organization-confirmation').close();busy=true;databaseWriting=true;
 send({action:restore?'restore_organization':'apply_organization',confirmation_sha256:shownOrganizationConfirmation});render();
});

function fileCoverRow(report,file){
 const row=report.items?.find(r=>pathKey(r.source?.path)===pathKey(file.path));
 if(!row)return {};return {state:row.state,cover:row.image?'找到本地图片，待确认':row.state==='unavailable'?'暂未完成，查看处理依据':'未找到本地图片'};
}
// 人类可读的处理依据：这次做了什么、还差什么、下一步。机器字段只留在技术详情里。
const technicalFieldLabels={adapter_task:'当前能力',status:'结果',execution_status:'执行结果',summary_text:'说明',source_mode:'音乐来源',scope:'范围',worklist_scope:'本次范围',playlist_id:'歌单',playlist_ids:'歌单',position_count:'曲目数',conversion_preset:'输出格式',conversion_remaining:'没做完的曲目数',conversion_summary:'完成情况',outputs:'生成的副本',export_status:'整理结果',cover_preparation:'封面副本状态',automatic_cover:'自动补全',ready_images:'待确认的图片',online_status:'联网查找',provided_key:'本次提供的密钥',recent_opened:'打开的历史记录',verified:'是否核对过',source_write:'是否改动原文件',rb_write:'是否改动曲库',imported_legacy:'是否来自旧版本',database_artwork_index:'曲库封面'};
function evidenceSummary(report){
 const items=[];
 const scope=report.worklist_scope,list=report.items??report.objects??report.result?.items??report.conversion_items??null;
 const count=Number.isInteger(scope?.position_count)?scope.position_count:(Array.isArray(list)?list.length:null);
 const where=scope?.mode==='whole_library'||report.source_mode==='library'?'整个曲库':'这次添加的音乐';
 items.push('处理范围：'+(count==null?where:where+'里的 '+count+' 首'));
 if(report.adapter_task==='convert'||report.conversion_items||report.outputs?.length){
  const made=report.outputs?.length??0,failed=(report.conversion_items??[]).filter(r=>r.state!=='success').length;
  items.push('已经生成 '+made+' 个新文件；原文件保留，同名不覆盖。');
  if(failed)items.push('还有 '+failed+' 首没有完成，可以只重做这几首，做好的副本不动。');
 }
 const scanned=report.result??report;
 const measured=Array.isArray(scanned?.items)?scanned.items.filter(r=>r.state==='completed'||r.scan?.status==='success').length:0;
 if(['audit','localcheck'].includes(report.adapter_task)||report.result){
  if(measured)items.push('已经检查完 '+measured+' 首的音频资料。');
  items.push('没检查或有疑问的音乐会留在清单里，逐条都能看到原因。');
 }
 if(report.local_index||report.automatic_cover){
  const auto=report.automatic_cover;
  items.push(auto?'封面：可以先自动补 '+(auto.ready??0)+' 首，已经补好 '+(auto.completed??0)+' 首。':'封面：找到 '+(report.local_index?.ready_images??0)+' 张图片等你确认。');
 }
 if(report.schema==='mixtape.dj-organization.v1'||report.plan_sha256)items.push(report.organization_stage==='applied'?'整理的改动已经写入，并且可以撤销。':'整理建议已经生成；写入前会先备份，并且要你确认。');
 items.push('这次没有自动转换、自动写入或联网写曲库；要动手的步骤都会先等你确认。');
 return items;
}
function technicalText(report){
 const rows=[],skip=/sha|hash|token|proof|pin|journal|signature|digest/i;
 const shown=value=>String(value).replace(/pcm_[a-z0-9]+/gi,'未压缩').replace(/[a-f0-9]{64}/gi,'已校验');
 const walk=(value,path)=>{
  if(value&&typeof value==='object'&&!Array.isArray(value)){for(const [key,next] of Object.entries(value)){if(skip.test(key))continue;walk(next,path?path+'.'+key:key);}return;}
  if(Array.isArray(value)){rows.push((technicalFieldLabels[path]??path)+'：'+value.length+' 项');return;}
  if(value===null){rows.push((technicalFieldLabels[path]??path)+'：无');return;}
  if(typeof value==='boolean'){rows.push((technicalFieldLabels[path]??path)+'：'+(value?'是':'否'));return;}
  if(typeof value==='number'){rows.push((technicalFieldLabels[path]??path)+'：'+value);return;}
  if(typeof value==='string')rows.push((technicalFieldLabels[path]??path)+'：'+shown(value.length>140?value.slice(0,140)+'…':value));
 };
 walk(report,'');
 rows.push('（这里只给排查用，日常不需要打开。）');
 return rows.slice(0,140).join('\n');
}
function renderEvidence(report){
 const list=document.createElement('ul');list.className='evidence-list';
 for(const item of evidenceSummary(report)){const li=document.createElement('li');li.textContent=item;list.append(li);}
 $('details').replaceChildren(list);
 $('evidence-tech').hidden=false;text('details-tech',technicalText(report));
}

// ---------- 统一入口的智能化准备层（只读清单 / 下载扫描 / 写库红绿灯） ----------
// 规则：这一层只「准备」不「决定」。清单、依据、红绿灯都在用户点开始之前给出；
// 出错不进弹窗，进「待人工」；默认不自动扫描用户的磁盘。
const intakeState=()=>view?.intake??null;
const planState=()=>intakeState()?.plan??null;
const termMap=[[/PCM/gi,'未压缩音频'],[/dBFS/g,'dB'],[/LUFS/g,'响度'],[/SHA-?256/gi,'校验值'],[/\bJSON\b/gi,'资料'],[/\bCLI\b/gi,'命令行'],[/exit[_ ]?code/gi,'退出状态'],[/\bRMS\b/,'平均电平']];
function plain(value){let raw=String(value??'');for(const [pattern,to] of termMap)raw=raw.replace(pattern,to);return raw;}
function sendPlan(){if(busy)return;busy=true;send({action:'plan'});render();}
function planWindow(){
 const select=document.getElementById('intake-window'),days=Number(document.getElementById('intake-days').value);
 const window=select.value||'today';
 return window==='custom'?{window,days:Number.isFinite(days)?Math.min(365,Math.max(1,Math.trunc(days))):7}:{window};
}
function renderOverview(){
 const card=$('overview-card');
 // 读取阶段也要看得见这张卡：正在读、已有真实进度、但还没有曲库时，不因为浏览面可见就把它藏起来
 // ——它上面的第一行就是读取卡片的正文（「正在读取音乐来源…」/「正在读取曲目：N / 5289 首」）。
 const reading=busy&&!!readProgress&&!view?.library;
 const show=shell&&route==='audio'&&(!$('browse-page')?.hidden||reading);
 card.hidden=!show;if(!show)return;
 card.replaceChildren();
 const plan=planState(),counts=plan?.counts,summary=view?.library?.library_summary;
 const scope=view?.library?.worklist_scope,scopeCount=scope?.position_count??scope?.positions?.length??null;
 const headline=document.createElement('strong');headline.className='overview-headline';
 headline.textContent=!view?(busy&&readProgress?readProgressLine():'正在读取音乐来源…'):summary?('rekordbox · 音乐收藏：'+summary.records+' 首音乐 · '+summary.playlists+' 个歌单'):busy?'正在只读读取曲库…':'还没有读取到曲库，可点「重新检测」或从处理记录打开已保存歌单';
 const facts=document.createElement('p');facts.className='small';
 const notes=[];
 if(summary)notes.push('当前范围 '+(scopeCount==null?'全库':scopeCount+' 个歌单位置'));
 if(counts?.total)notes.push('本次清单 '+counts.total+' 首');
 const covers=plan?.items?.find(i=>i.id==='covers');
 notes.push(covers&&covers.state==='known'?'缺封面 '+covers.count+' 首（上次扫描结果，可重新扫描）':'封面数量要开始扫描后才知道');
 facts.textContent=notes.join(' · ')+'。';
 card.append(headline,facts);
 // 真实内容：歌单列表和曲目列表都来自刚读到的曲库。
 const playlists=(view?.library?.playlists??[]).slice(0,12);
 if(playlists.length){
  const caption=document.createElement('p');caption.className='small';
  caption.textContent='歌单（真实读取，显示前 '+playlists.length+' 个，共 '+(summary?.playlists??playlists.length)+' 个）';
  const list=document.createElement('ul');list.className='basis-list';
  for(const item of playlists){const li=document.createElement('li');li.textContent=(item.display_name??item.name??'未命名歌单')+(Number.isInteger(item.entries)?' · '+item.entries+' 首':' · 成员待解析');list.append(li);}
  card.append(caption,list);
 }
 const tracks=(view?.library?.objects??[]).slice(0,10);
 if(tracks.length){
  const caption=document.createElement('p');caption.className='small';
  caption.textContent='曲目（真实读取，显示前 '+tracks.length+' 首，共 '+(scopeCount??tracks.length)+' 首）';
  const list=document.createElement('ul');list.className='basis-list';
  for(const row of tracks){const li=document.createElement('li');li.textContent=[displayName(row),row.artist].filter(Boolean).join(' · ');list.append(li);}
  card.append(caption,list);
 }
 // 可以做什么：进入各能力的那几个按钮；清单本身不再拦在入口。
 const actions=document.createElement('div');actions.className='actions';
 const start=button('开始处理',()=>openPage('plan'));start.className='primary';start.id='overview-start';decorate(start,'button.overview.start');
 const find=button('查找今天下载的音乐',()=>{openPage('plan');if(!busy){busy=true;send({action:'intake_scan',window:'today'});render();}});
 find.className='plain';find.id='overview-intake';decorate(find,'button.overview.intake');
 const convert=button('转换音乐',()=>openPage('convert'));convert.className='plain';decorate(convert,'cap.item.convert');
 const cover=button('补全封面',()=>openPage('cover'));cover.className='plain';decorate(cover,'cap.item.cover');
 const check=button('检查音质',()=>openPage('localcheck'));check.className='plain';decorate(check,'cap.item.localcheck');
 const refresh=button('刷新清单',sendPlan);refresh.className='plain';refresh.id='overview-refresh';decorate(refresh,'button.overview.refresh');
 actions.append(start,convert,cover,check,find,refresh);card.append(actions);
 // 「开始前清单」降级成一个可展开的简短状态摘要，而不是入口页。
 const details=document.createElement('details');details.className='disclosure';
 const label=document.createElement('summary');
 label.textContent=plan?('开始前清单：'+plain(plan.summary)):'开始前清单：正在准备…';
 const body=document.createElement('p');body.className='small';
 body.textContent=(plan?plain(plan.confirm):'这一页只列清单，不会开始处理。')+' 清单只描述计划：在点「开始处理」之前不会改动任何文件，也不会写入 rekordbox。';
 details.append(label,body);
 card.append(details);
 const boundary=document.createElement('p');boundary.className='small boundary-line';
 boundary.textContent='全部在本机完成，不上传你的音乐；点「开始处理」之前不会改动任何文件，也不会写入 rekordbox。';
 card.append(boundary);
}
function renderPlanPage(){
 const page=$('plan-page');const show=shell&&route==='plan';
 page.hidden=!show;if(!show)return;
 const plan=planState(),gate=plan?.write_gate;
 text('plan-title','开始前清单');
 text('plan-summary',plan?plain(plan.summary):'正在准备这次清单…这一页只列清单，不会开始处理。');
 text('plan-note',(plan?plain(plan.confirm):'这一页只列清单。')+' 全部在本机完成，不上传你的音乐；联网查封面只在你点了查找之后，并且会先告诉你会发送什么（歌名和艺人）。');
 const items=$('plan-items');items.replaceChildren();
 for(const item of plan?.items??[]){
  const li=document.createElement('li');li.className='plan-item';
  const head=document.createElement('div');head.className='plan-item-head';
  const name=document.createElement('strong');name.textContent=item.label;
  const count=document.createElement('span');count.className='small';
  count.textContent=item.state==='planned'?(item.badge??'还没做好'):item.state==='unknown'?'先留白':Number.isInteger(item.count)?item.count+' 首':'—';
  head.append(name,count);li.append(head);
  if(item.note){const note=document.createElement('p');note.className='small';note.textContent=plain(item.note);li.append(note);}
  if(item.boundary){const boundary=document.createElement('p');boundary.className='small';boundary.textContent=plain(item.boundary);li.append(boundary);}
  const basis=(item.basis??[]).filter(row=>row&&(!Array.isArray(row)||row.length));
  if(basis.length||item.next){
   const details=document.createElement('details');details.className='disclosure';
   const summary=document.createElement('summary');summary.textContent='依据与下一步';
   details.append(summary);
   if(basis.length){
    const list=document.createElement('ul');list.className='basis-list';
    for(const row of basis){const entry=document.createElement('li');entry.textContent=plain(typeof row==='string'?row:[row.name,row.reason].filter(Boolean).join(' · '));list.append(entry);}
    details.append(list);
   }
   if(item.next){
    const actions=document.createElement('div');actions.className='actions';
    const next=button(item.next.label,()=>{if(item.next.kind==='route'&&item.next.page)openPage(item.next.page);else sendPlan();});
    next.className='plain';actions.append(next);details.append(actions);
   }
   li.append(details);
  }
  items.append(li);
 }
 const samples=$('plan-samples'),sampleItems=$('plan-sample-items');
 const picks=plan?.samples??[];samples.hidden=!plan;sampleItems.replaceChildren();
 if(plan)text('plan-samples-note',plain(plan.samples_note));
 for(const pick of picks){
  const li=document.createElement('li');
  const name=document.createElement('strong');name.textContent=plain(pick.name);
  const why=document.createElement('span');why.className='small';why.textContent=plain(pick.why);
  li.append(name,why);sampleItems.append(li);
 }
 const gateCard=$('plan-gate');gateCard.hidden=!gate;
 if(gate){
  const light=$('plan-gate-light');
  light.className='light '+(gate.level??'');light.textContent={green:'绿灯',yellow:'黄灯',red:'红灯'}[gate.level]??'';
  text('plan-gate-headline',plain(gate.headline));
  text('plan-gate-howto',plain(gate.howto));
  text('plan-gate-note',plain(gate.note));
  $('plan-gate-checks').replaceChildren(...(gate.checks??[]).map(check=>{const li=document.createElement('li');li.textContent=plain(check.label+'：'+check.value);return li;}));
  setLabel('plan-gate-check',gate.next?.label??'重新检测');
 }
 const riskCard=$('plan-risks');const risks=(plan?.risks??[]).filter(row=>row.state!=='ok');riskCard.hidden=!risks.length;
 $('plan-risk-items').replaceChildren(...risks.map(risk=>{const li=document.createElement('li');li.textContent=plain(risk.text);return li;}));
 const rows=$('plan-rows'),queue=plan?.queue??[];
 rows.replaceChildren();
 for(const row of queue){
  const li=document.createElement('li');li.className='plan-row';
  const label=document.createElement('label');label.className='plan-choice';
  const input=document.createElement('input');input.type='checkbox';input.id='plan-file-'+row.key;input.checked=selected.has(row.key);
  input.setAttribute('aria-label','选择 '+plain(row.name));
  input.addEventListener('change',()=>{input.checked?selected.add(row.key):selected.delete(row.key);render();});
  const body=document.createElement('span');body.className='plan-row-text';
  const name=document.createElement('strong');name.className='plan-row-name';name.textContent=plain(row.name);
  const meta=document.createElement('span');meta.className='small';
  meta.textContent=[row.kind,row.already_processed?'已处理过 · 可以跳过':null,row.quality_note?'有需要留意的线索':null].filter(Boolean).join(' · ');
  body.append(name,meta);
  if(row.folder){const folder=document.createElement('span');folder.className='small plan-folder';folder.textContent=plain(row.folder);body.append(folder);}
  label.append(input,body);li.append(label);
  const basis=document.createElement('details');basis.className='disclosure';
  const summary=document.createElement('summary');summary.textContent='依据';
  basis.append(summary);
  const list=document.createElement('ul');list.className='basis-list';
  for(const line of row.basis??[]){const entry=document.createElement('li');entry.textContent=plain(line);list.append(entry);}
  basis.append(list);li.append(basis);
  rows.append(li);
 }
 const empty=$('plan-empty');empty.hidden=queue.length>0;
 if(!queue.length)empty.textContent=view?'清单里还没有音乐。可以把文件拖进来，或者用上面的「查找下载的音乐」。':'正在读取音乐来源…';
 text('plan-selected','已勾选 '+selected.size+' 首');
 $('plan-start').disabled=busy||selected.size===0;
 setLabel('plan-start',plan&&selected.size?`开始处理（${selected.size} 首）`:'开始处理');
 $('plan-refresh').disabled=busy;
}
function renderIntake(){
 const card=$('intake-card');const show=shell&&route==='plan';
 card.hidden=!show;if(!show)return;
 const state=intakeState(),settings=state?.settings??null,scan=state?.scan??null;
 $('intake-auto').checked=!!settings?.auto_load_today;
 $('intake-auto').disabled=busy;
 const daysLabel=$('intake-days-label');daysLabel.hidden=$('intake-window').value!=='custom';
 $('intake-window').disabled=busy;$('intake-days').disabled=busy;
 $('intake-scan').disabled=busy;$('intake-add-folder').disabled=busy;
 $('intake-load').disabled=busy;$('intake-load').hidden=!(scan&&scan.found>0);
 if(scan)setLabel('intake-load',`加入本次清单（${scan.found} 首）`);
 const folders=scan?.directories??[];
 if(scan){
  $('intake-badge').hidden=false;
  text('intake-badge',`${scan.window_label} · 找到 ${scan.found} 首`);
  text('intake-status',(scan.load_text?plain(scan.load_text)+' ':'')+plain(scan.note)+(scan.limit_reached?' 这次列出的数量已经到上限，先处理这些再回来看。':''));
 }else{
  $('intake-badge').hidden=true;
  text('intake-status','默认看今天；点「查找下载的音乐」才会开始查找（不会自己扫描你的电脑）。');
 }
 const items=$('intake-items');items.replaceChildren();
 for(const row of scan?.items??[]){
  const li=document.createElement('li');
  const name=document.createElement('strong');name.className='intake-name';name.textContent=plain(row.name);
  const meta=document.createElement('span');meta.className='small';
  meta.textContent=[row.modified_text,row.kind,row.already_processed?'已处理过 · 可以跳过':null].filter(Boolean).join(' · ');
  const folder=document.createElement('span');folder.className='small';folder.textContent=plain(row.folder);
  li.append(name,meta,folder);items.append(li);
 }
 // 「看过哪些文件夹」同时是来源列表：自己加的可以撤掉，撤回只改设置，不动任何音乐。
 const known=settings?.folders??[];
 const listed=known.length?known:folders;
 const stateOf=path=>folders.find(row=>row.path===path)?.state??'这次没有查找';
 const sources=$('intake-sources');sources.hidden=!listed.length;
 $('intake-folders').replaceChildren(...listed.map(row=>{
  const li=document.createElement('li');
  const label=document.createElement('span');label.className='intake-folder-label';
  label.textContent=plain(`${row.label}：${stateOf(row.path)}`);
  li.append(label);
  if(row.kind==='added'){
   const remove=button('移除',()=>{if(!busy)send({action:'intake_remove_folder',index:row.index});});
   remove.className='plain';remove.disabled=busy;
   remove.setAttribute('aria-label','移除这个来源文件夹 '+plain(row.path));
   li.append(remove);
  }
  return li;
 }));
 // 「自动找出各平台的下载文件夹」：真功能。卡片来自 settings.source_discovery（能力卡），
 // 结果来自 state.discovery（后端只读发现，运行一次就在；谁都不预勾选）。
 const planned=$('intake-planned');const sourceCard=settings?.source_discovery??scan?.source_discovery;const discovery=state?.discovery??null;
 planned.hidden=!sourceCard;
 if(sourceCard){
  planned.replaceChildren();
  if(sourceCard.state!=='ready'){const badge=document.createElement('span');badge.className='planned-badge';badge.textContent=sourceCard.badge??'还没做好';planned.append(badge);}
  const title=document.createElement('p');title.textContent=sourceCard.title??'';
  const note=document.createElement('p');note.textContent=plain(sourceCard.note??'');
  const boundary=document.createElement('p');boundary.className='small';boundary.textContent=plain(sourceCard.boundary??'');
  planned.append(title,note,boundary);
  if(!discovery){
   const actions=document.createElement('div');actions.className='actions';
   const run=button(sourceCard.action?.label??'自动找出下载文件夹',()=>{if(busy)return;busy=true;send({action:'intake_discover_folders'});render();});
   run.className='primary';run.disabled=busy;run.id='intake-discover';
   actions.append(run);planned.append(actions);
  }else{
   const summary=document.createElement('p');summary.className='small';summary.setAttribute('role','status');
   summary.textContent=`${plain(discovery.status_line??'')}：找到 ${discovery.found_count??0} 个位置${(discovery.missing_count??0)?`；另有 ${discovery.missing_count} 处没找到，下面说清了原因`:''}。谁都没有预先勾选。`;
   planned.append(summary);
   const list=document.createElement('ul');list.className='basis-list';
   for(const row of discovery.found??[]){
    const li=document.createElement('li');
    const label=document.createElement('label');label.className='plan-choice';
    if(row.music_folder){
     const input=document.createElement('input');input.type='checkbox';input.disabled=(!row.addable)||busy;
     input.checked=discoveryChecked.has(row.id)&&row.addable;
     input.setAttribute('aria-label','加入 '+plain(row.path??''));
     input.addEventListener('change',()=>{input.checked?discoveryChecked.add(row.id):discoveryChecked.delete(row.id);render();});
     label.append(input);
    }
    const body=document.createElement('span');body.className='plan-row-text';
    const name=document.createElement('strong');name.textContent=plain(`${row.platform_label} · ${row.kind_label}`);
    const path=document.createElement('span');path.className='small plan-folder';path.textContent=plain(row.path??'');
    const meta=document.createElement('span');meta.className='small';
    meta.textContent=[`依据：${row.basis_label}${row.verified?'（本机已核实过）':'（本机未核实）'}`,row.entries_text,row.already_added?'已经加入':(row.music_folder?null:'不是音乐文件夹，仅供参考')].filter(Boolean).join(' · ');
    body.append(name,path,meta);label.append(body);li.append(label);
    const details=document.createElement('details');details.className='disclosure';
    const sum=document.createElement('summary');sum.textContent='依据小结';
    const ul=document.createElement('ul');ul.className='basis-list';
    for(const line of [row.detail,row.hint_label,row.evidence]){if(!line)continue;const entry=document.createElement('li');entry.textContent=plain(String(line));ul.append(entry);}
    details.append(sum,ul);li.append(details);
    list.append(li);
   }
   planned.append(list);
   if((discovery.missing??[]).length){
    const missing=document.createElement('details');missing.className='disclosure';missing.open=true;
    const sum=document.createElement('summary');sum.textContent=`没找到的 ${discovery.missing.length} 处（为什么没查它）`;
    const ul=document.createElement('ul');ul.className='basis-list';
    for(const row of discovery.missing){const li=document.createElement('li');li.textContent=plain(row.sentence??row.detail??'');ul.append(li);}
    missing.append(sum,ul);planned.append(missing);
   }
   const pending=[...discoveryChecked].filter(id=>(discovery.found??[]).some(row=>row.id===id&&row.addable));
   const actions=document.createElement('div');actions.className='actions';
   const add=button(pending.length?`把勾选的加入来源文件夹（${pending.length} 个）`:'把勾选的加入来源文件夹',()=>{if(busy||!pending.length)return;busy=true;send({action:'intake_add_discovered_folders',ids:pending});render();});
   add.className='primary';add.disabled=busy||pending.length===0;add.id='intake-discovery-add';
   const rescan=button('重新查找',()=>{if(busy)return;busy=true;send({action:'intake_discover_folders'});render();});
   rescan.className='plain';rescan.disabled=busy;rescan.id='intake-discovery-rescan';
   actions.append(add,rescan);planned.append(actions);
   if(discovery.added?.message){const outcome=document.createElement('p');outcome.className='small';outcome.setAttribute('role','status');outcome.textContent=plain(discovery.added.message);planned.append(outcome);}
   const scope=document.createElement('p');scope.className='small boundary-line';scope.textContent=plain(discovery.scope??'');planned.append(scope);
  }
 }
}
function renderSmartQueue(records,report){
 const local=route==='convert'||route==='localcheck'&&checkLocalFiles;
 const zone=$('drop-zone');zone.hidden=!local;
 const row=$('queue-select-row');row.hidden=!local;
 $('queue-select-all').disabled=busy;$('queue-invert').disabled=busy;$('queue-clear').disabled=busy;
 const failures=[];
 for(const [index,row] of records.entries()){
  const key=inspectKey(row,index);
  const reason=row.input_error?'这个文件读不到，可能位置变了或文件不完整。':row.conversion_failed?'这一步没有完成，原件保留。':null;
  if(reason)failures.push({name:displayName(row),reason,next:'查看这首后可以只重做它',inspect:key});
 }
 const manual=$('manual-queue');
 manual.hidden=failures.length===0;
 if(failures.length){
  text('manual-count',failures.length+' 项待你处理');
  $('manual-items').replaceChildren(...failures.slice(0,50).map(row=>{
   const li=document.createElement('li');
   const name=document.createElement('strong');name.className='manual-name';name.textContent=plain(row.name);
   const reason=document.createElement('span');reason.className='small';reason.textContent=plain(row.reason);
   const actions=document.createElement('div');actions.className='actions';
   const look=button('查看这首',()=>inspectRow(row.inspect,true));look.className='plain';look.disabled=busy;
   const retry=button('重做没做完的音乐',()=>{const target=$('continue-recent');if(!target.hidden)target.click();else $('records').click();});
   retry.className='plain';retry.disabled=busy;
   actions.append(look,retry);
   li.append(name,reason,actions);return li;
  }));
 }else{
  text('manual-count','');
  $('manual-items').replaceChildren();
 }
 // 省事账单：只列真实发生过的数量，没有的不编。
 const bill=$('bill');const outputs=report?.outputs?.length??0;
 const skipped=(report?.automatic_cover?.already_present??0);
 const applied=report?.organization_stage==='applied'||report?.rb_write===true;
 const showBill=!!report&&(outputs>0||applied||skipped>0);
 bill.hidden=!showBill;
 if(showBill){
  const lines=[];
  if(outputs>0)lines.push(`生成新副本 ${outputs} 首`);
  if(skipped>0)lines.push(`已有封面、直接跳过 ${skipped} 首`);
  if(report?.automatic_cover?.completed)lines.push(`补好封面 ${report.automatic_cover.completed} 首`);
  if(report?.automatic_cover?.needs_review)lines.push(`有 ${report.automatic_cover.needs_review} 首封面要你核对`);
  if(failures.length)lines.push(`没完成的 ${failures.length} 首已经在「待人工处理」里`);
  text('bill-headline',outputs>0?`这次帮你少手动处理了 ${outputs} 首：不用自己解包、不用自己换格式、不用逐首核对文件名。`:(report?.summary_text?plain(report.summary_text):'这次的处理结果已经保存。'));
  $('bill-items').replaceChildren(...lines.map(line=>{const li=document.createElement('li');li.textContent=line;return li;}));
  $('bill-restart').hidden=!applied;
  $('bill-rollback').hidden=!applied;
  $('bill-open').hidden=outputs===0;
 }
}
function renderRecent(){
 const entries=view?.recent?.entries??[];$('recent-empty').hidden=entries.length>0;
 $('recent-items').replaceChildren(...entries.map(r=>{const li=document.createElement('li'),body=document.createElement('div'),name=document.createElement('strong'),note=document.createElement('p');name.textContent=r.label+(r.files?' · '+r.files+' 首':'');note.className='small';note.textContent=(r.saved_at?new Date(r.saved_at*1000).toLocaleString('zh-CN')+' · ':'')+(r.summary??'结果待核对');body.append(name,note);li.append(body);const open=button('打开记录',()=>{recentOpening=true;busy=true;send({action:'open_recent',id:r.id});render();});open.disabled=busy||r.state==='unavailable';li.append(open);return li;}));
}
function renderKeys(visible){
 $('key-help').hidden=!visible;const key=view?.provided_key;
 text('key-summary',key?.configured?'本次已提供：'+key.name+'；只读使用，不保存密钥内容。':'尚未提供密钥；不需要密钥的歌曲可直接处理。');
 $('clear-key').hidden=!key?.configured;
}
function renderFileCovers(report){
 const show=report?.adapter_task==='filecovers'&&!report.cover_preparation;
 $('file-cover-candidates').hidden=!show;
 const nodes=[];if(show)for(const row of report.items??[]){
  const file=view?.files?.find(f=>pathKey(f.path)===pathKey(row.source?.path));if(!file)continue;
  const li=document.createElement('li'),name=document.createElement('span');name.textContent=file.name+' · '+(row.image?'图片待确认':row.state==='unavailable'?'暂未完成，原件保留':'未找到本地图片');li.append(name);
  if(row.image){const b=button('查看图片',()=>{busy=true;send({action:'preview_file_cover',key:file.key});render();});b.disabled=busy;li.append(b);}nodes.push(li);
 }$('file-cover-items').replaceChildren(...nodes);
}
$('read-file-covers').addEventListener('click',()=>{busy=true;send({action:'read_file_covers',selected:[...selected]});render();});
$('pick-key-file').addEventListener('click',()=>send({action:'pick_key_file'}));
$('pick-key-database').addEventListener('click',()=>send({action:'pick_key_database'}));
$('clear-key').addEventListener('click',()=>{busy=true;send({action:'clear_key'});render();});


// ---------- 统一入口：清单 / 下载查找 / 来源文件夹 / 省事账单 / 拖入 ----------
function showPlanConfirmation(plan){
 const dialog=$('plan-confirm'),items=[];
 text('plan-confirm-summary',plain(plan.summary));
 for(const item of plan.items??[]){
  if(item.state==='nothing')continue;
  const li=document.createElement('li');
  li.textContent=Number.isInteger(item.count)?`${item.label}：${item.count} 首`:`${item.label}：${item.badge??item.note??'先留白'}`;
  items.push(li);
 }
 const skipped=document.createElement('li');
 skipped.textContent='入库 rekordbox：这次不做（还没做好），点了也不会改你的曲库';
 items.push(skipped);
 $('plan-confirm-items').replaceChildren(...items);
 const format=$('device').value?'按目标设备自动适配':targetLabels[$('preset').value]??'当前格式';
 text('plan-confirm-boundary',`这次按「${format}」为勾选的 ${selected.size} 首生成新副本：原文件保留、同名不覆盖，也不会写入 rekordbox。开始后随时可以停止。`);
 if(!dialog.open)dialog.showModal();
 $('confirm-plan').focus();
}
function startConversion(){
 if(busy)return;busy=true;
 send({action:'convert',selected:[...selected],preset:$('device').value?'Original':$('preset').value,device:$('device').value||null,sample_rate:$('device').value||!$('sample-rate').value?null:Number($('sample-rate').value)});
 render();
}
function invertSelection(){const next=new Set();for(const f of view?.files??[])if(!selected.has(f.key))next.add(f.key);selected=next;render();}
$('intake-window').addEventListener('change',()=>{$('intake-days-label').hidden=$('intake-window').value!=='custom';render();});
$('intake-scan').addEventListener('click',()=>{if(busy)return;busy=true;send({action:'intake_scan',...planWindow()});render();});
$('intake-load').addEventListener('click',()=>{if(busy)return;busy=true;send({action:'intake_load',...planWindow()});render();});
$('intake-add-folder').addEventListener('click',()=>{if(!busy)send({action:'intake_add_folder'});});
$('intake-auto').addEventListener('change',()=>{if(busy)return;busy=true;send({action:'intake_autoload',enabled:$('intake-auto').checked});render();});
$('plan-refresh').addEventListener('click',sendPlan);
$('plan-gate-check').addEventListener('click',()=>{const gate=planState()?.write_gate;if(gate?.next?.kind==='discover'&&!$('discover').hidden){$('discover').click();return;}sendPlan();});
$('plan-format').addEventListener('click',()=>openPage('convert'));
$('plan-select-all').addEventListener('click',()=>{selected=new Set((view?.files??[]).map(f=>f.key));render();});
$('plan-invert').addEventListener('click',invertSelection);
$('plan-clear').addEventListener('click',()=>{selected=new Set();render();});
$('plan-start').addEventListener('click',()=>{const plan=planState();if(busy||!plan||!selected.size)return;showPlanConfirmation(plan);});
$('close-plan-confirm').addEventListener('click',()=>$('plan-confirm').close());
$('confirm-plan').addEventListener('click',()=>{$('plan-confirm').close();openPage('convert');startConversion();});
$('plan-confirm').addEventListener('cancel',event=>{if(busy)event.preventDefault();});
$('queue-select-all').addEventListener('click',()=>{selected=new Set((view?.files??[]).map(f=>f.key));render();});
$('queue-invert').addEventListener('click',invertSelection);
$('queue-clear').addEventListener('click',()=>{selected=new Set();render();});
$('drop-zone').addEventListener('click',()=>{if(!busy)$('add-files').click();});
$('drop-zone').addEventListener('keydown',event=>{if(event.key==='Enter'||event.key===' '){event.preventDefault();if(!busy)$('add-files').click();}});
// 统一入口的主要按钮图标：静态按钮在启动时接线一次；动态创建的按钮在渲染时接线。
function decorateShellButtons(){
 for(const [id,slot] of [['plan-start','button.plan.start'],['plan-refresh','button.plan.refresh'],['plan-select-all','button.plan.select_all'],['plan-gate-check','button.plan.gate_check'],['plan-format','button.plan.format'],['intake-scan','button.intake.scan'],['intake-load','button.intake.load'],['intake-add-folder','button.intake.add_folder'],['add-files','button.queue.add_files'],['queue-select-all','button.queue.select_all'],['about','button.about.open'],['about-update-check','button.about.update'],['about-open-notices','button.about.notices'],['about-open-logs','button.about.logs'],['about-copy-diag','button.about.copy']])decorate($(id),slot);
}
if(shell)decorateShellButtons();
$('bill-open').addEventListener('click',()=>$('open-output').click());
$('bill-rollback').addEventListener('click',()=>prepareOrganizationConfirmation('restore'));

// ---------- Q30：入库 rekordbox 与 音乐分类 两个页面 ----------
// 规则：这一层只做只读核对与展示；写入一律要先审阅、要用户确认，并且受写库门保护。
let rbimportAutoRows=false,classifyBinding=null,classifyChosen=new Map();
const rbimportState=()=>view?.rbimport??null;
const classifyState=()=>view?.classify??null;
const classifySourceLabel={musicbrainz:'MusicBrainz（开放目录）',discogs:'Discogs（风格词表）',bandcamp:'Bandcamp',beatport:'Beatport'};
const classifyStatusText={ok:'可用',consulted:'可用（本次核对过）',no_match:'可用，但本次没有找到对应条目',not_consulted:'这次没有核对',not_found:'没有找到对应条目',version_mismatch:'版本对不上（不混用）',rate_limited:'被限速，稍后可以再试',network_unavailable:'网络不可用',bot_wall:'被防护挡住（如实记录，未绕过）',blocked:'被拒绝（如实记录，未绕过）',not_configured:'没有配置',not_probed:'这次没有探测',unknown:'还没核对'};
const classifyTokenText={configured:'已提供密钥（可选）',absent_optional:'没有密钥也能用（可选）',required_but_absent:'需要密钥但没有'};
const classifySourceOf={model:'模型',online:'在线',library:'库内',user_choice:'你选的'};
function classLabel(name){const parts=String(name??'').split('---');return parts.length>1?parts[0]+' / '+parts.slice(1).join('---'):String(name??'');}
function classBasisText(basis){const rows=(basis??[]).map(key=>classifySourceOf[key]??key);return rows.length?rows.join(' + '):'';}
function renderRbImport(){
 const page=$('rbimport-page');const show=shell&&route==='rbimport';
 page.hidden=!show;if(!show)return;
 const state=rbimportState(),plan=state?.plan??null,chosen=state?.root??null,gate=state?.gate??null;
 const summary=state?.summary??null,candidates=state?.candidates??[];
 $('rbimport-plan').hidden=!chosen;
 $('rbimport-plan').disabled=busy;
 $('rbimport-find').disabled=busy;$('rbimport-pick-folder').disabled=busy;
 $('rbimport-root-badge').hidden=!chosen;text('rbimport-root-badge',chosen?plain(chosen):'');
 $('rbimport-candidates').replaceChildren(...candidates.map(row=>{
  const li=document.createElement('li');
  const name=document.createElement('strong');name.className='intake-name';name.textContent=plain(row.path);
  const meta=document.createElement('span');meta.className='small';
  meta.textContent=(row.summary?.playlists??[]).map(item=>item.name+' '+item.count+' 首').join(' · ')||'读不出歌单';
  li.append(name,meta);
  const choose=button('用这个导入集',()=>{if(busy)return;busy=true;send({action:'rb_import_select',path:row.path});render();});
  choose.className='plain';choose.disabled=busy;li.append(choose);return li;
 }));
 if(chosen){
  const list=(summary?.playlists??[]).map(item=>item.name+' '+item.count+' 首').join(' · ');
  text('rbimport-pick-state',plain('已选择：'+chosen+(list?'（'+list+'）':'')));
  text('rbimport-summary',plan?plain(plan.summary_text??''):'还没有核对。点「开始核对」：程序只读检查这份导入集和曲库，看完再决定要不要写。');
 }else{
  text('rbimport-pick-state',plain(candidates.length?'找到 '+candidates.length+' 个可以用的导入集，选一个再核对。':'还没有找到导入集：点「查找导入集」在常用位置找，或者直接「选择文件夹…」。'));
  text('rbimport-summary','这一页先只读核对：看过要写什么、现在能不能写，再决定要不要进入受控写入。');
 }
 const planCard=$('rbimport-plan-card');planCard.hidden=!plan;
 if(plan){
  text('rbimport-plan-badge',plan.reuse_precheck?.basis==='read_only_precheck'?'只读核对':'');
  text('rbimport-plan-summary',plain(plan.summary_text??''));
  const playlists=plan.playlists??[],precheck=plan.reuse_precheck??{};
  const countsByPlaylist=new Map((precheck.playlists??[]).map(item=>[item.name,item.counts??{}]));
  $('rbimport-playlists').replaceChildren(...playlists.map(item=>{
   const li=document.createElement('li');
   const name=document.createElement('strong');name.className='intake-name';
   name.textContent=plain(item.name+' · '+item.count+' 条');
   const meta=document.createElement('span');meta.className='small';
   const counts=countsByPlaylist.get(item.name)??{};
   const parts=[];if(Number.isInteger(counts.new))parts.push('新建 '+counts.new);
   if(Number.isInteger(counts.reuse_exact))parts.push('复用已有文件 '+counts.reuse_exact);
   if(Number.isInteger(counts.reuse_embed_pending))parts.push('复用但还要补封面 '+counts.reuse_embed_pending);
   if(Number.isInteger(counts.conflict))parts.push('冲突 '+counts.conflict);
   meta.textContent=parts.length?parts.join(' · '):'逐条状态待核对';
   const note=document.createElement('span');note.className='small';
   note.textContent='将写入 rekordbox 的歌单名：'+plain(item.rekordbox_name)+'；来源文件夹：'+plain(item.target_dir);
   const rows=button('预览要写入的行（'+item.count+' 条）',()=>{if(busy)return;busy=true;send({action:'rb_import_db_plan',playlist:item.name,playlist_name:item.rekordbox_name});render();});
   rows.className='plain';rows.disabled=busy;
   li.append(name,meta,note,rows);return li;
  }));
  const covers=plan.plan?.cover_states??{};
  const coverText=Object.entries(covers).map(([key,value])=>({embedded_present:'文件里已有封面',retained_only_missing_embedded:'需要把留存封面写进 rekordbox',missing:'还没有封面'}[key]??key)+' '+value+' 条').join(' · ');
  text('rbimport-precheck',plain('本次会写什么：'+plan.plan?.item_count+' 条目录成员；封面：'+coverText+'；导入集里暂存的封面会保留。'));
  text('rbimport-plan-boundary',plain('核对记录只写进导入集文件夹里的一个子目录（两个核对文档），音乐文件和曲库一个字都没改。'));
  const samples=plan.samples??[];$('rbimport-samples-box').hidden=!samples.length;
  $('rbimport-samples').replaceChildren(...samples.map(row=>{
   const li=document.createElement('li');
   const name=document.createElement('strong');name.className='intake-name';name.textContent=plain(row.name);
   const meta=document.createElement('span');meta.className='small';
   const stateText={new:'要新建文件',reuse_exact:'复用已有文件',reuse_embed_pending:'复用，但要补封面',conflict:'需要你先核对'}[row.state]??row.state;
   meta.textContent=plain(row.playlist+' · '+stateText+' · '+(row.cover==='embedded_present'?'封面在文件里':'封面另行保留'));
   li.append(name,meta);return li;
  }));
 }
 const dbPlans=state?.db_plans??{};const rows=Object.entries(dbPlans);
 const rowsCard=$('rbimport-rows');rowsCard.hidden=!rows.length;
 if(rows.length){
  $('rbimport-rows-list').replaceChildren(...rows.map(([playlist,preview])=>{
   const li=document.createElement('li');
   const name=document.createElement('strong');name.className='intake-name';
   name.textContent=plain((preview.rekordbox_name??playlist)+'：'+(({planned:'可以写',refused:'还不能写',audio_tools_missing:'工具没装齐'})[preview.status]??preview.status));
   const meta=document.createElement('span');meta.className='small';
   if(preview.status==='planned'){
    const counts=preview.counts??{};
    meta.textContent=plain('曲目行：新建 '+counts.content_created+'、复用已有 '+counts.content_reused+'；歌单行 '+counts.playlist+'；歌单成员行 '+counts.placement+'；封面文件 '+(preview.artwork_files??0)+' 张。');
   }else meta.textContent=plain(preview.reason_text??preview.summary_text??'这次没有形成预览。');
   li.append(name,meta);
   for(const sample of preview.samples??[]){
    const row=document.createElement('span');row.className='small';
    row.textContent=plain('抽样：'+sample.title+' · '+(sample.mode==='reuse'?'复用曲库里已有的条目':'新建曲目行'));
    li.append(row);
   }
   return li;
  }));
  const first=rows[0][1];
  text('rbimport-rows-badge',first.status==='planned'?'写入预览':'');
  text('rbimport-rows-summary',plain(first.status==='planned'?first.summary_text:(first.reason_text??'这次没有形成预览。')));
  text('rbimport-rows-note',plain('这份预览读的是你的曲库文件，但完全没有改动它；真正写入前还会再核对一次。'));
 }
 const gateCard=$('rbimport-gate');gateCard.hidden=!gate;
 if(gate){
  const light=$('rbimport-gate-light');
  light.className='light '+(gate.level??'');light.textContent={green:'绿灯',yellow:'黄灯',red:'红灯'}[gate.level]??'';
  text('rbimport-gate-headline',plain(gate.headline));
  text('rbimport-gate-howto',plain(gate.howto));
  text('rbimport-gate-when',plain('什么时候能写：'+gate.when_writable));
  const before=(gate.before_write??[]).length?'写前会做：'+gate.before_write.join('；')+'。':'';
  text('rbimport-gate-note',plain((gate.can_write?'':'现在还不能写库：本版本的写库开关是关的，点了哪里都不会改你的曲库。')+before+' '+(gate.note??'')));
  $('rbimport-gate-checks').replaceChildren(...(gate.checks??[]).map(check=>{const li=document.createElement('li');li.textContent=plain(check.label+'：'+check.value);return li;}));
 }else text('rbimport-gate-note','');
 rbimportChainRows();
}
function renderClassify(){
 const page=$('classify-page');const show=shell&&route==='classify';
 page.hidden=!show;if(!show)return;
 const report=classifyState();
 text('classify-count','已勾选 '+selected.size+' 首 / 共 '+(view?.files??[]).length+' 首');
 $('classify-run').disabled=busy||selected.size===0;
 $('classify-online').disabled=busy||selected.size===0;
 text('classify-state',plain(busy?'正在处理；分类在本机完成，不会上传音频。':(selected.size?'准备好了：点「本机分类」开始。':'先去「转换音乐」或「检查音质」把音乐加进来并勾选。')));
 if(report){
  const counts=report.counts??{};
  text('classify-summary',plain(report.summary_text??''));
  const online=report.online??null;
  const sourceRows=[];
  if(online?.sources?.length){
   for(const source of online.sources){
    const li=document.createElement('li');
    const name=document.createElement('strong');name.className='intake-name';name.textContent=classifySourceLabel[source.name]??source.name;
    const meta=document.createElement('span');meta.className='small';
    const status=source.status??((source.provider_status!==null&&source.provider_status!==undefined)?source.provider_status:source.probe_status);
    const extra=[];
    if(Number.isInteger(source.checked_tracks)&&source.checked_tracks>0)extra.push('本次核对 '+source.checked_tracks+' 首'+(source.matched_tracks?('，查到 '+source.matched_tracks+' 首'):'，没有找到对应条目'));
    if(source.token_state)extra.push('密钥：'+(classifyTokenText[source.token_state]??source.token_state));
    meta.textContent=plain('状态：'+(classifyStatusText[status]??status??'还没核对')+(extra.length?('；'+extra.join('；')):''));
    li.append(name,meta);sourceRows.push(li);
   }
  }else{
   const li=document.createElement('li');li.className='small';
   li.textContent='这次只在本机分类，没有联网；需要更稳的结论可以再点「联网核对后再分类」。';
   sourceRows.push(li);
  }
  $('classify-sources').replaceChildren(...sourceRows);
  text('classify-items-badge',plain('一致 '+(counts.confirmed??0)+' · 单一来源 '+(counts.limited??0)+' · 需要选边 '+(counts.conflict??0)+' · 待定 '+(counts.unknown??0)));
  $('classify-items-card').hidden=false;
  const binding=JSON.stringify([report.session,report.analysis?.sha256??null,(report.items??[]).length]);
  if(classifyBinding!==binding){classifyBinding=binding;classifyChosen=new Map();for(const item of report.items??[])if(item.suggested)classifyChosen.set(item.id,item.suggested);}
  $('classify-items').replaceChildren(...(report.items??[]).map(item=>{
   const li=document.createElement('li');
   const name=document.createElement('strong');name.className='intake-name';name.textContent=plain(item.name);
   const line=document.createElement('span');line.className='small';line.textContent=plain(item.verdict_line??'');
   const who=document.createElement('span');who.className='small';
   const decision=item.decision??{};
   const displayed=classifyChosen.get(item.id)??decision.class_name??null;
   const top=(item.candidates??[])[0];
   who.textContent=plain('建议：'+(displayed?classLabel(displayed):'待定')+(decision.basis_text?(' · 依据：'+classBasisText(decision.basis)+'（'+decision.basis_text+'）'):'')+(top?(' · 最像的一个相似度 '+Number(top.cosine_similarity).toFixed(2)+'（不是概率）'):''));
   li.append(name,line,who);
   if(decision.library?.message){const library=document.createElement('span');library.className='small';library.textContent=plain(decision.library.message);li.append(library);}
   if(decision.verdict==='conflict'&&decision.conflict){
    const card=document.createElement('span');card.className='small';
    card.textContent=plain(decision.conflict.message??'模型和在线来源对不上。');
    const actions=document.createElement('div');actions.className='actions';
    const model=button('用模型建议：'+classLabel(decision.conflict.model?.class_name),()=>{if(busy)return;busy=true;send({action:'classify_resolve',id:item.id,choice:'model'});render();});
    const onlineSide=button('用在线结果：'+classLabel(decision.conflict.online?.class_name),()=>{if(busy)return;busy=true;send({action:'classify_resolve',id:item.id,choice:'online'});render();});
    model.className='plain';onlineSide.className='plain';model.disabled=busy;onlineSide.disabled=busy;
    actions.append(model,onlineSide);li.append(card,actions);
   }else if(item.state==='held'||decision.verdict==='unknown'){
    const hold=document.createElement('span');hold.className='small';
    hold.textContent=plain(item.state==='held'?'这首没能读出结果（还需要你听一下再定）。':'待定。');
    li.append(hold);
   }
   const candidates=(item.candidates??[]).slice(0,5);
   if(candidates.length){
    const pick=document.createElement('select');
    pick.setAttribute('aria-label','选择 '+item.name+' 的风格');pick.append(new Option('暂不采用',''));
    for(const candidate of candidates)pick.append(new Option(classLabel(candidate.class_name),candidate.class_name));
    pick.value=classifyChosen.get(item.id)??'';
    pick.disabled=busy;
    pick.addEventListener('change',()=>{pick.value?classifyChosen.set(item.id,pick.value):classifyChosen.delete(item.id);render();});
    li.append(pick);
   }
   return li;
  }));
  $('classify-plan-build').disabled=busy||classifyChosen.size===0;
  const plan=report.write_plan??null;
  const planCard=$('classify-plan-card');planCard.hidden=!plan;
  if(plan){
   text('classify-plan-badge','不会直接写入');
   text('classify-plan-summary',plain('共 '+(plan.rows??[]).length+' 首可以生成写计划'+(plan.refused?.length?('，'+(plan.refused.length)+' 首还在等待'):'')+'。'));
   const lines=[];
   for(const row of plan.rows??[]){
    const li=document.createElement('li');
    const name=document.createElement('strong');name.className='intake-name';name.textContent=plain(row.name);
    const meta=document.createElement('span');meta.className='small';
    const parts=[];
    for(const change of row.changes??[]){
     const label={'djmdContent.Genre':'风格标签','djmdContent.Commnt':'备注'}[change.target]??change.target;
     parts.push(label+'：'+(change.before?('把「'+change.before+'」替换为「'+change.after+'」'):('写入「'+change.after+'」')));
    }
    if(row.mytag)parts.push('标签名：'+(row.mytag.definition_required?'新建并挂上「':'挂上「')+row.mytag.name+'」');
    meta.textContent=plain(parts.join('；'));
    li.append(name,meta);lines.push(li);
   }
   for(const refused of plan.refused??[]){
    const li=document.createElement('li');
    const name=document.createElement('strong');name.className='intake-name';name.textContent=plain(refused.name);
    const meta=document.createElement('span');meta.className='small';meta.textContent=plain(refused.reason_text??refused.reason??'');
    li.append(name,meta);lines.push(li);
   }
   $('classify-plan-list').replaceChildren(...lines);
   text('classify-plan-note',plain((plan.next??'')+' '+(plan.note??'')));
  }else{
   text('classify-plan-note',plain('勾选想要的建议后，点「生成/刷新写计划」：只会得到一份可审阅清单，不会改曲库。'));
  }
 }else{
  text('classify-summary','还没有分类。先勾选音乐，再点「本机分类」。');
  $('classify-items-card').hidden=true;$('classify-plan-card').hidden=true;
  $('classify-sources').replaceChildren();
 }
}
$('rbimport-find').addEventListener('click',()=>{if(busy)return;busy=true;send({action:'rb_import_discover'});render();});
$('rbimport-pick-folder').addEventListener('click',()=>{if(!busy)send({action:'rb_import_pick_folder'});});
$('rbimport-plan').addEventListener('click',()=>{if(busy)return;busy=true;rbimportAutoRows=true;send({action:'rb_import_plan'});render();});
$('rbimport-gate-check').addEventListener('click',()=>{if(busy)return;busy=true;send({action:'rb_import_gate'});render();});
$('classify-run').addEventListener('click',()=>{if(busy||!selected.size)return;busy=true;send({action:'classify_run',selected:[...selected]});render();});
$('classify-online').addEventListener('click',()=>{if(busy||!selected.size)return;busy=true;send({action:'classify_online',selected:[...selected]});render();});
$('classify-plan-build').addEventListener('click',()=>{if(busy||!classifyChosen.size)return;busy=true;
 send({action:'classify_write_plan',accepted:[...classifyChosen].map(([id,class_name])=>({id,class_name})),genre:$('classify-field-genre').checked,mytag:$('classify-field-mytag').checked,comment:$('classify-field-comment').checked});render();});
// 核对完成后自动把第一个歌单的「写入行预览」也跑一遍（只读；其余歌单由页面按钮触发）。
function rbimportChainRows(){
 if(!rbimportAutoRows||busy)return false;
 const state=rbimportState(),plan=state?.plan;
 if(!plan||!state?.root)return false;
 const first=(plan.playlists??[])[0];if(!first)return false;
 if(Object.keys(state.db_plans??{}).length)return false;
 rbimportAutoRows=false;busy=true;
 send({action:'rb_import_db_plan',playlist:first.name,playlist_name:first.rekordbox_name});
 return true;
}
// 问答条上的唯一主按钮：动词 + 数量，按的是「当前选中集」。
// 一个主按钮：按一下就跑链路里的下一步；写库那一步会先要一次确认。

$('browse-primary').addEventListener('click',()=>{if(busy)return;if(chainConfirming){chainConfirmWrite();return;}chainStart();});
$('mode-banner-exit').addEventListener('click',()=>{if(busy)return;$('mode-banner').hidden=true;const report=currentReport();if(report?.recent_opened?.continuation){busy=true;send({action:'new_preparation'});render();return;}busy=true;send({action:'discover'});render();});
$('metadata-tab-style').addEventListener('click',()=>{if(busy||route==='organize')return;openPage('organize');});
$('metadata-tab-ratings').addEventListener('click',()=>{if(busy||route==='ratings')return;openPage('ratings');});

render();
})();
