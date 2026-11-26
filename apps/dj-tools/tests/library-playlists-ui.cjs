'use strict';
// Actual shipped UI; an offline IPC fixture proves requests, not native/DB UAT.
const assert=require('node:assert/strict');
const fs=require('node:fs'),path=require('node:path');
const {chromium}=require(process.env.MIXTAPE_PLAYWRIGHT_MODULE||'playwright');
const ui=path.resolve(__dirname,'../ui');
const boot={title:'Mixtape 音频准备',tasks:[{id:'convert',label:'转换音乐'},{id:'cover',label:'补全封面'},{id:'localcheck',label:'检查音质'}]};
const htmlFor=configuration=>fs.readFileSync(path.join(ui,'index.html'),'utf8').replace('__STYLE__',fs.readFileSync(path.join(ui,'style.css'),'utf8'))
 .replace('__BOOT__',JSON.stringify(configuration)+';window.requests=[];window.ipc={postMessage:s=>window.requests.push(JSON.parse(s))}')
 .replace('__SCRIPT__',fs.readFileSync(path.join(ui,'app.js'),'utf8'));
const html=htmlFor(boot);
const files=[{key:0,path:'F:/fixture/a.flac',name:'Local A',format_hint:'FLAC'}];
const objects=['a','b','c'].map(id=>({object_ref:id,track_id:id,title:'Track '+id,artist:'Artist',path:'F:/fixture/'+id+'.wav',history:{excluded:false}}));
const library={library_summary:{records:3,playlists:4,positions:4},objects,playlists:[
 {id:'p1',name:'Downtempo',display_name:'Collection / Downtempo',entries:2},
 {id:'p2',name:'中文',display_name:'Collection / 中文',entries:2},
 {id:'empty',name:'Empty',display_name:'Empty',entries:0},
 {id:'smart',name:'Smart',entries:null,membership_state:'dynamic_members_not_evaluated'}],
 worklist_scope:{mode:'whole_library',playlist_id:null,objects}};
const view={files,output:'F:/fixture/output',library,report:null};
const scoped=(ids,refs)=>({...library,objects:objects.filter(o=>refs.includes(o.object_ref)),worklist_scope:{mode:ids.length>1?'playlists':'playlist',playlist_id:ids.length===1?ids[0]:null,playlist_ids:ids,objects:objects.filter(o=>refs.includes(o.object_ref))}});
let browser;const results=[];
async function fresh(configuration=boot){
 const page=await browser.newPage({viewport:{width:1280,height:820}}),errors=[];
 page.on('pageerror',e=>errors.push(e.message));await page.route('**/*',r=>r.abort());await page.setContent(configuration===boot?html:htmlFor(configuration));let sequence=0;
 page.deliver=data=>page.evaluate(e=>window.mixtape.receive(e),{kind:'result',sequence:++sequence,view:data});
 page.event=data=>page.evaluate(e=>window.mixtape.receive(e),{...data,sequence:++sequence});page.errors=errors;await page.deliver(view);return page;
}
async function requests(page){return page.evaluate(()=>window.requests);}
async function test(name,fn,configuration=boot){const p=await fresh(configuration);try{await fn(p);assert.deepEqual(p.errors,[]);results.push({name,status:'PASS'});}catch(e){results.push({name,status:'FAIL',error:e.stack});}finally{await p.close();}}
// Portable controls use the actual schema, not real measurement provenance.
// Root may explicitly supply immutable retained JSON for the positive cases.
const crypto=require('node:crypto');
const evidenceScreenshots=[];
const syntheticQuality=(codec='ape',rate=44100,bits=16,seconds=3)=>({schema:'mixtape.quality-explanation.v1',codec,sample_rate_hz:rate,stored_precision_bits:bits,precision_basis:bits===null?'unknown_or_not_applicable_to_lossy_encoding':'same_file_probe_stored_precision',channels:2,encoding_family:codec==='mp3'?'lossy_family':'lossless_family',decoded_sample_format:codec==='mp3'?'fltp':'s16',scan_status:'success',decode_status:'completed',pcm_status:'completed',source_authenticity:'unknown',ancestry:'unknown',quality_used_for_taste:false,quality_score:null,taste_rating:null,
 pcm_facts:{sample_rate_hz:rate,channels:2,decoded_seconds:seconds,sample_frames:Math.round(rate*seconds),samples:Math.round(rate*seconds)*2,sample_peak_linear:0.9772,peak_dbfs:-0.2,rms_dbfs:-17.26,clipped_samples:0,clipping_definition:'abs(sample)>=1.0_threshold_count_not_flat_top_or_true_peak',statistics_scope:'first_audio_stream_interleaved_sample_peak_rms_not_true_peak_lufs_or_master'},
 spectrum:{state:'measured',analysis:'hann_2048_fft_128_distributed_frames_first_60_seconds_mono_44100',decoded_sample_count:Math.min(60,seconds)*44100,strong_bandwidth_drop_hz:null,possible_lossy_transcode_or_filtered_master:false,source_authenticity:'unknown'},spectrum_analysis_rate_hz:44100,spectrum_max_seconds:60,spectrum_interpretation_zh:'谱线仅是带宽线索；低通、采样率、母带处理和有损编码都可能导致截止。',summary_zh:'模拟控制资料，非真实音质验证。'});
const syntheticRow=(id,q)=>({path:'F:/synthetic-quality/'+id+(q.codec==='mp3'?'.mp3':q.codec==='ape'?'.ape':'.wav'),object_ref:id,track_id:id,uuid:'synthetic-'+id,title:'模拟 '+id,artist:'模拟控制',state:'current_verified',quality:q,scan:{status:'success',pcm_facts:q.pcm_facts},spectrum:q.spectrum});
function syntheticEvidenceFixture(){
 const local_cases=['ape-old','ape-current','wav-b','wav-c'].map(id=>({id,row:syntheticRow(id,syntheticQuality(id.startsWith('wav')?'pcm_s16le':'ape',44100,16,id.startsWith('wav')?3:60.48))}));
 const objects=[syntheticRow('mp3-48000',syntheticQuality('mp3',48000,null,234.31145833333332)),syntheticRow('mp3-44100',syntheticQuality('mp3',44100,null,338.85739229024944))];
 const worklist_scope={schema:'mixtape.library-worklist-scope.v1',mode:'playlists',playlist_id:null,playlist_ids:['p1','p2'],position_count:5,objects:objects.map(o=>({object_ref:o.object_ref,track_id:o.track_id,uuid:o.uuid,path:o.path}))};
 return {schema:'mixtape.quality-ui-retained-metadata.v1',evidence_inputs:'synthetic_control',local_cases,library_report:{adapter_task:'audit',source_mode:'library',adapter_playlist_id:null,adapter_playlist_ids:['p1','p2'],status:'selected_quality_result',execution_status:'completed',objects,worklist_scope,playlists:[{id:'p1',name:'模拟一',entries:2},{id:'p2',name:'模拟二',entries:3}]}};
}
let qualityEvidence=syntheticEvidenceFixture(),qualityEvidenceError=null;
try{
 const input=process.env.MIXTAPE_QUALITY_UI_FIXTURE,sha=process.env.MIXTAPE_QUALITY_UI_FIXTURE_SHA256;
 if(input||sha){
  assert.ok(input&&/^[a-f0-9]{64}$/.test(sha??''),'both explicit actual fixture path and SHA256 are required');
  assert.ok(path.isAbsolute(input)&&/^[fF]:[\\/]/.test(input),'actual fixture must be an explicit F metadata file');
  const bytes=fs.readFileSync(input);assert.equal(crypto.createHash('sha256').update(bytes).digest('hex'),sha,'actual fixture SHA256 must match');
  const actual=JSON.parse(bytes);assert.equal(actual.schema,'mixtape.quality-ui-retained-metadata.v1');assert.equal(actual.evidence_inputs,'actual_retained_metadata');
  assert.deepEqual(actual.local_cases.map(c=>c.id),['ape-old','ape-current','wav-b','wav-c']);assert.equal(actual.library_report.objects.length,2);
  assert.deepEqual(actual.library_report.adapter_playlist_ids,['p1','p2']);assert.equal(actual.media_or_key_contents_read,false);
  for(const c of actual.local_cases)assert.equal(c.row.quality.schema,'mixtape.quality-explanation.v1');
  qualityEvidence=actual;
 }
}catch(e){qualityEvidenceError=e;}
async function evidenceImage(p,name){
 const folder=process.env.MIXTAPE_QUALITY_UI_SCREENSHOTS;if(!folder)return;
 assert.ok(path.isAbsolute(folder)&&/^[fF]:[\\/]/.test(folder),'screenshot output must be owned F');
 const output=path.join(folder,name+'.png');assert.equal(fs.existsSync(output),false,'preserve earlier screenshots');
 await p.screenshot({path:output});evidenceScreenshots.push({name,path:output,viewport:{width:1280,height:820},native_GUI:'NOT_RUN'});
}
async function deliverLocalQuality(p,row,id){
 await p.click('#task-localcheck');const source=row.path??row.fact?.path;
 await p.deliver({...view,library:null,files:[{key:20,path:source,name:id,format_hint:row.quality?.codec??'UNKNOWN'}],report:{adapter_task:'localcheck',source_write:false,rb_write:false,status:'completed',result:{items:[row]}}});
 assert.equal(await p.locator('#rows tr').count(),1);assert.equal(await p.locator('#item-details').evaluate(e=>e.open),false);
}
async function expandQuality(p,n=0){await p.locator('#row-'+n).press('Enter');assert.equal(await p.locator('#item-details').evaluate(e=>e.open),true);assert.equal(await p.locator('#item-audio').isVisible(),true);}
function qualityLibrary(report){return {library_summary:{records:report.objects.length,playlists:report.playlists.length,positions:5},objects:report.objects,playlists:report.playlists,worklist_scope:report.worklist_scope};}
const healthEvidenceBoot={title:'Mixtape 全库体检',tasks:[{id:'audit',label:'曲库体检'},{id:'reviewlist',label:'待检查清单'},{id:'history',label:'检查记录'}]};
async function runQualityEvidenceTests(){
 await test('QUALITY-1 actual-schema APE and controlled WAV display native storage specifications while details stay collapsed',async p=>{
  for(const c of qualityEvidence.local_cases){
   await deliverLocalQuality(p,c.row,c.id);await evidenceImage(p,'QUALITY-1-'+c.id+'-collapsed');await expandQuality(p);await evidenceImage(p,'QUALITY-1-'+c.id+'-expanded');
   const audio=await p.locator('#item-audio').textContent();assert.match(audio,/44100\s*Hz/);assert.match(audio,/16\s*位.*存储/);assert.match(audio,/2\s*声道/);assert.match(audio,c.id.startsWith('wav')?/PCM/i:/APE/i);
   assert.match(await p.locator('#item-state').textContent(),/音源真实性.*未知|真实.*来源.*未知/);assert.deepEqual(await requests(p),[]);
   await p.locator('#item-details summary').click();
  }
 });
 await test('QUALITY-2 actual multi-playlist MP3 displays native rate and null stored precision never follows legacy decoder32',async p=>{
  const original=qualityEvidence.library_report;await p.deliver({...view,files:[],library:qualityLibrary(original),report:original});
  assert.equal(await p.locator('#rows tr').count(),2);assert.match(await p.locator('#choose-playlists').textContent(),/2 个歌单/);
  for(const legacy of [false,true]){
   const report=structuredClone(original);if(legacy)for(const o of report.objects){o.quality.bits_per_sample=32;o.quality.sample_rate=96000;}
   await p.deliver({...view,files:[],library:qualityLibrary(report),report});
   for(let n=0;n<report.objects.length;n++){
    await expandQuality(p,n);const audio=await p.locator('#item-audio').textContent();assert.match(audio,new RegExp(report.objects[n].quality.sample_rate_hz+'\\s*Hz'));assert.match(audio,/位深.*(?:未知|不适用)/);assert.match(audio,/有损/);assert.doesNotMatch(audio,/32\s*位|96000\s*Hz/);assert.match(audio,/2\s*声道/);
   }
  }
  assert.deepEqual(await requests(p),[]);
 },healthEvidenceBoot);
 await test('QUALITY-3 historical quality uses the exact old playlist union and inspecting real parameters does not start work',async p=>{
  const original=qualityEvidence.library_report,report={...structuredClone(original),recent_opened:{verified:true,continuation:null,automatic_processing:false,readonly_backend_compatibility:{mode:'authenticated_historical_library_quality_readonly',historical_measurement:true,current_measurement:false,processing_authority:false}}};
  await p.deliver({...view,files:[],library:scoped(['p2'],['c']),report,reopened_task:'controlled-quality-history'});
  assert.equal(await p.locator('#rows tr').count(),2);assert.match(await p.locator('#action-scope').textContent(),/2 个歌单/);assert.equal(await p.locator('#source-badge').textContent(),'历史结果');assert.equal(await p.locator('#choose-playlists').isVisible(),false);
  await expandQuality(p);assert.match(await p.locator('#item-audio').textContent(),new RegExp(original.objects[0].quality.sample_rate_hz+'\\s*Hz'));assert.equal(await p.locator('#continue-recent').isVisible(),false);assert.deepEqual(await requests(p),[]);
 },healthEvidenceBoot);
 await test('QUALITY-4 PCM and first60 spectrum explain completed measurement and sample-statistics limits',async p=>{
  const c=qualityEvidence.local_cases.find(c=>c.id==='ape-current');await deliverLocalQuality(p,c.row,c.id);await expandQuality(p);
  const state=await p.locator('#item-state').textContent();assert.match(state,/解码.*(?:已完成|completed)/);assert.match(state,/PCM.*(?:已完成|completed)/);assert.match(state,/峰值|sample.?peak/i);assert.match(state,/RMS/i);assert.match(state,/削波|阈值/);assert.match(state,/60\s*秒/);assert.match(state,/不.*(?:LUFS|响度)/i);assert.match(state,/线索/);assert.match(state,/未知/);assert.deepEqual(await requests(p),[]);
 });
 await test('QUALITY-5 suspicious cutoff control remains a bandwidth clue and cannot confirm fake lossless',async p=>{
  const row=structuredClone(qualityEvidence.local_cases[0].row);row.quality.spectrum={...row.quality.spectrum,strong_bandwidth_drop_hz:16000,possible_lossy_transcode_or_filtered_master:true,source_authenticity:'unknown'};row.spectrum=row.quality.spectrum;
  await deliverLocalQuality(p,row,'synthetic-cutoff-control');await expandQuality(p);const state=await p.locator('#item-state').textContent();assert.match(state,/带宽.*(?:下降|线索)/);assert.match(state,/未知/);assert.doesNotMatch(state,/(?:确认|已证实|确定)(?:为|是)?假无损|已确认有损转制|确定真实无损/);assert.deepEqual(await requests(p),[]);
  // Explicit synthetic enum control; no real short-audio measurement is claimed.
  const short=structuredClone(qualityEvidence.local_cases[0].row);short.quality.spectrum={state:'insufficient_samples',source_authenticity:'unknown',frames:0,decoded_sample_count:512,strong_bandwidth_drop_hz:null,possible_lossy_transcode_or_filtered_master:false};short.spectrum=short.quality.spectrum;
  await deliverLocalQuality(p,short,'synthetic-insufficient-samples-control');await expandQuality(p);
  const insufficient=await p.locator('#item-state').textContent();assert.match(insufficient,/频谱.*(?:不足|无法判断)/);assert.match(insufficient,/未知/);assert.doesNotMatch(insufficient,/(?:确认|已证实|确定)(?:为|是)?假无损|已确认有损转制|确定真实无损/);assert.deepEqual(await requests(p),[]);
 });
 await test('QUALITY-6 absent partial unsupported and encrypted facts remain readable unknowns instead of invented zero specifications',async p=>{
  for(const status of ['unknown','partial','unsupported','encrypted_unavailable']){
   const row={path:'F:/synthetic-quality/'+status+'.bin',quality:{schema:'mixtape.quality-explanation.v1',codec:'unknown',scan_status:status,decode_status:'unknown',pcm_status:'unknown',sample_rate_hz:null,stored_precision_bits:null,channels:null,source_authenticity:'unknown',spectrum:{state:'unknown'}}};
   await deliverLocalQuality(p,row,'synthetic-'+status);await expandQuality(p);const audio=await p.locator('#item-audio').textContent();assert.match(audio,/采样率.*(?:未知|未确认)/);assert.match(audio,/位深.*(?:未知|未确认)/);assert.match(audio,/声道.*(?:未知|未确认)/);assert.doesNotMatch(audio,/undefined|NaN|\b0\s*Hz|\b0\s*位/);assert.doesNotMatch(await p.locator('#item-state').textContent(),/已测量|解码已完成|PCM.*已完成/);
  }
  // Synthetic stale-source controls retain genuine old technical values; they
  // do not authenticate the current source or permit fresh-measurement wording.
  for(const state of ['held','retained_source_unverified']){
   const row=structuredClone(qualityEvidence.local_cases[0].row);row.state=state;assert.equal(row.path??row.fact?.path,row.fact?.path??row.path,'synthetic clone retains the original exact matching source path');
   await deliverLocalQuality(p,row,'synthetic-stale-source-'+state);await expandQuality(p);
   const retained=await p.locator('#item-audio').textContent();assert.match(retained,/44100\s*Hz/);assert.match(retained,/16\s*位.*存储/);
   const status=await p.locator('#item-state').textContent();assert.match(status,/历史|来源待核对|当前未核验|未核验/);assert.doesNotMatch(status,/已测量|当前已核验|重新测量已完成/);
  }
  assert.deepEqual(await requests(p),[]);
 });
 await test('QUALITY-7 first60 spectrum sample count is never displayed as the duration of a longer MP3',async p=>{
  const report=qualityEvidence.library_report;await p.deliver({...view,files:[],library:qualityLibrary(report),report});
  for(let n=0;n<report.objects.length;n++){assert.ok(report.objects[n].quality.pcm_facts.decoded_seconds>200);assert.equal(report.objects[n].quality.spectrum.decoded_sample_count,2646000);assert.doesNotMatch(await p.locator('#row-'+n+' .artist').textContent(),/(?:^|\s|·)1:00(?:$|\s|·)/);}
  assert.deepEqual(await requests(p),[]);
 },healthEvidenceBoot);
}

(async()=>{
 if(qualityEvidenceError)throw qualityEvidenceError;
 browser=await chromium.launch({headless:true,executablePath:process.env.MIXTAPE_BROWSER_EXECUTABLE||chromium.executablePath()});
 await test('Startup automatically discovers metadata without audio, network or writes',async p=>{
  await p.event({kind:'ready'});assert.deepEqual(await requests(p),[{action:'discover'}]);
  await p.deliver(view);assert.equal(await p.locator('#item-details').evaluate(e=>e.open),false);
 });
 await test('Quality defaults to rekordbox despite local converter inputs; cache reuse is automatic',async p=>{
  await p.click('#task-localcheck');assert.equal(await p.locator('#rows tr').count(),3);assert.equal(await p.locator('#choose-playlists').isVisible(),true);
  await p.click('#primary');assert.deepEqual((await requests(p)).at(-1),{action:'scan_playlists',playlists:[],fresh:false});
 });
 await test('Recovered library stays visibly saved and retains scope until the user explicitly starts work',async p=>{
  const sourceNotice='rekordbox 正在使用曲库，已恢复上次保存的歌单资料。尚未扫描或修改音乐。';
  await p.deliver({...view,library:{...scoped(['p1','p2'],['a','b','c']),saved_library_context:true,automatic_library_restore:true,source_notice:sourceNotice}});
  for(const route of ['cover','localcheck']){await p.click('#task-'+route);assert.match(await p.locator('#source-title').textContent(),/已保存歌单/);assert.equal(await p.locator('#source-summary').textContent(),sourceNotice);assert.match(await p.locator('#choose-playlists').textContent(),/2 个歌单/);}
  assert.deepEqual(await requests(p),[]);await p.click('#choose-playlists');await p.uncheck('[data-playlist-id="p2"]');await p.click('#apply-playlists');
  assert.deepEqual(await requests(p),[{action:'view_playlists',playlists:['p1']}]);
  await p.deliver({...view,library:{...scoped(['p1'],['a','b']),saved_library_context:true,automatic_library_restore:true,source_notice:sourceNotice}});
  assert.equal(await p.locator('#source-summary').textContent(),sourceNotice);await p.click('#primary');assert.deepEqual((await requests(p)).at(-1),{action:'scan_playlists',playlists:['p1'],fresh:false});
 });
 await test('Multi-select preserves searches and sends exact IDs only, without starting work',async p=>{
  await p.click('#task-cover');await p.click('#choose-playlists');await p.check('[data-playlist-id="p2"]');
  await p.fill('#playlist-search','Down');await p.check('[data-playlist-id="p1"]');await p.fill('#playlist-search','');
  assert.equal(await p.locator('[data-playlist-id="p2"]').isChecked(),true);assert.equal(await p.locator('[data-playlist-id="smart"]').isDisabled(),true);
  await p.click('#apply-playlists');assert.deepEqual(await requests(p),[{action:'view_playlists',playlists:['p1','p2']}]);
  await p.deliver({...view,library:scoped(['p1','p2'],['a','b','c'])});assert.match(await p.locator('#choose-playlists').textContent(),/2 个歌单/);
  await p.click('#primary');assert.deepEqual((await requests(p)).at(-1),{action:'scan_covers',playlists:['p1','p2']});
 });
 await test('Deselecting the last playlist cannot silently expand to the whole library',async p=>{
  await p.deliver({...view,library:scoped(['p1'],['a','b'])});await p.click('#task-localcheck');await p.click('#choose-playlists');
  await p.uncheck('[data-playlist-id="p1"]');assert.equal(await p.locator('#apply-playlists').isDisabled(),true);assert.equal(await p.locator('#playlist-all').isChecked(),false);
  await p.check('#playlist-all');await p.click('#apply-playlists');assert.deepEqual(await requests(p),[{action:'view_playlists',playlists:[]}]);
 });
 await test('Quality results display only the selected union and preserve fresh/rescan intent',async p=>{
  const selectedLibrary=scoped(['p1','p2'],['a','b']);
  await p.deliver({...view,library:selectedLibrary,report:{adapter_task:'localcheck',source_mode:'library',adapter_playlist_id:null,adapter_playlist_ids:['p1','p2'],objects,worklist_scope:selectedLibrary.worklist_scope}});
  await p.click('#task-localcheck');assert.equal(await p.locator('#rows tr').count(),2);assert.equal(await p.locator('#rows').textContent().then(s=>s.includes('Track c')),false);
  await p.check('#fresh');await p.click('#primary');assert.deepEqual((await requests(p)).at(-1),{action:'scan_playlists',playlists:['p1','p2'],fresh:true});
 });
 await test('Adding files retains earlier checked paths and local scan remains an explicit alternative',async p=>{
  const expanded=[{...files[0],key:4},{key:7,path:'F:/fixture/b.flac',name:'Local B',format_hint:'FLAC'}];
  await p.deliver({...view,files:expanded});assert.equal(await p.locator('#file-4').isChecked(),true);assert.equal(await p.locator('#file-7').isChecked(),true);
  assert.equal(await p.locator('#select-all').isVisible(),true);await p.click('#task-localcheck');assert.equal(await p.locator('#rows tr').count(),3);
  await p.click('#add-files');assert.deepEqual((await requests(p)).at(-1),{action:'pick_files'});
  const more=[...expanded,{key:8,path:'F:/fixture/c.flac',name:'Local C',format_hint:'FLAC'}];await p.deliver({...view,files:more});
  assert.equal(await p.locator('#choose-playlists').isVisible(),false);await p.click('#primary');assert.deepEqual((await requests(p)).at(-1),{action:'scan_files',selected:[4,7,8]});
  await p.deliver({...view,files:more});await p.click('#use-library');assert.equal(await p.locator('#rows tr').count(),3);
  await p.click('#task-convert');assert.equal(await p.locator('#file-4').isChecked(),true);assert.equal(await p.locator('#file-8').isChecked(),true);
 });
 await test('Empty playlists stay empty; errors and progress retain source/range safely',async p=>{
  const empty=scoped(['empty'],[]);await p.deliver({...view,library:empty});await p.click('#task-localcheck');assert.equal(await p.locator('#primary').isDisabled(),true);assert.equal(await p.locator('#empty').isVisible(),true);
  await p.deliver({...view,library:scoped(['p1','p2'],['a','b'])});await p.click('#primary');await p.event({kind:'progress',message:'正在检测第 1 首'});assert.equal(await p.locator('#conversion-progress').isVisible(),true);
  await p.event({kind:'result',error:'controlled_read_failure',view:{...view,library:scoped(['p1','p2'],['a','b'])}});assert.equal(await p.locator('#error').isVisible(),true);assert.match(await p.locator('#choose-playlists').textContent(),/2 个歌单/);assert.equal(await p.locator('#rows tr').count(),2);
 });
 await test('Cover is scan then explicit smart completion; uncertain items stay reviewable',async p=>{
  await p.click('#task-cover');await p.click('#primary');assert.deepEqual((await requests(p)).at(-1),{action:'scan_covers',playlists:[]});
  const report={adapter_task:'cover',adapter_playlist_id:null,adapter_playlist_ids:[],objects,worklist_scope:library.worklist_scope,
   local_index:{entries:[],ready_images:2},automatic_cover:{scan_sha256:'a'.repeat(64),ready:2,completed:0,held:1,needs_review:0,items:[]}};
  await p.deliver({...view,report});assert.equal(await p.locator('#primary').textContent(),'自动补全 2 首');
  await p.click('#primary');assert.deepEqual((await requests(p)).at(-1),{action:'complete_covers',scan_sha256:'a'.repeat(64)});
  await p.deliver({...view,report:{...report,automatic_cover:{...report.automatic_cover,ready:0,completed:2,already_present:1,items:[{object_ref:'c',state:'already_present'}]}}});assert.equal(await p.locator('#primary').isDisabled(),true);
  assert.match(await p.locator('#rows').textContent(),/已有嵌入封面/);assert.match(await p.locator('#boundary').textContent(),/1 首已有封面已跳过/);
  assert.equal(await p.locator('#scan-covers-again').isVisible(),true);await p.click('#scan-covers-again');assert.deepEqual((await requests(p)).at(-1),{action:'scan_covers',playlists:[]});
 });
 await test('Saved smart completion resumes the bound scan without a new search or range',async p=>{
  await p.deliver({...view,report:{adapter_task:'cover',adapter_playlist_ids:[],objects,worklist_scope:library.worklist_scope,automatic_cover:{ready:1,scan_sha256:'a'.repeat(64)},recent_opened:{continuation:'smart_cover_completion'}},reopened_task:'saved-smart-cover'});
  await p.click('#task-cover');assert.equal(await p.locator('#continue-recent').textContent(),'继续自动补全');await p.click('#continue-recent');assert.deepEqual((await requests(p)).at(-1),{action:'continue_recent'});
 });
 await test('Upgraded completed checks show historical evidence without implying fresh measurement or automatic work',async p=>{
  await p.click('#records');await p.deliver({...view,recent:{entries:[{id:'saved-quality',label:'检查音质',task:'localcheck',status:'completed'}]}});
  await p.getByRole('button',{name:'打开'}).click();assert.deepEqual((await requests(p)).at(-1),{action:'open_recent',id:'saved-quality'});
  const report={adapter_task:'localcheck',status:'completed',objects:[{...objects[0],path:files[0].path,quality:{source_authenticity:'unknown'}}],
   recent_opened:{verified:true,continuation:null,automatic_processing:false,readonly_backend_compatibility:{mode:'authenticated_historical_localcheck_readonly',historical_measurement:true,current_measurement:false,processing_authority:false}}};
  await p.deliver({...view,report,reopened_task:'saved-quality'});
  assert.equal(await p.locator('#source-title').textContent(),'本地音乐 · 上次检查');assert.equal(await p.locator('#source-badge').textContent(),'历史结果');
  assert.match(await p.locator('#source-summary').textContent(),/未重新检测/);assert.equal(await p.locator('#continue-recent').isVisible(),false);
  assert.equal((await requests(p)).length,2,'opening only requests listing and the selected history, never a scan');
  await p.click('#task-cover');assert.doesNotMatch(await p.locator('#source-summary').textContent(),/未重新检测/);await p.click('#task-localcheck');
  assert.match(await p.locator('#source-summary').textContent(),/未重新检测/);assert.equal((await requests(p)).length,2);
  await p.click('#primary');assert.deepEqual((await requests(p)).at(-1),{action:'scan_files',selected:[0]});
 });
 for(const scenario of [{route:'localcheck',boot},{route:'audit',boot:{title:'Mixtape 曲库体检',tasks:[{id:'audit',label:'曲库体检'},{id:'reviewlist',label:'待检查清单'},{id:'history',label:'检查记录'}]}}])for(const current of ['retained','cold']){
  await test('Historical playlist quality keeps its old scope and explicit return: '+scenario.route+' '+current,async p=>{
   const active=current==='retained'?scoped(['p2'],['c']):null;
   await p.deliver({...view,library:active});await p.click('#records');
   await p.deliver({...view,library:active,recent:{entries:[{id:'saved-library-quality',label:'上次曲库检查',task:scenario.route,status:'completed'}]}});
   await p.getByRole('button',{name:'打开记录'}).click();
   const oldScope=scoped(['p1','p2'],['a','b']);
   const report={adapter_task:scenario.route,source_mode:'library',status:'selected_quality_result',execution_status:'completed',adapter_playlist_id:null,adapter_playlist_ids:['p1','p2'],objects,playlists:library.playlists,worklist_scope:oldScope.worklist_scope,
    recent_opened:{verified:true,continuation:null,automatic_processing:false,readonly_backend_compatibility:{mode:'authenticated_historical_library_quality_readonly',historical_measurement:true,current_measurement:false,processing_authority:false}}};
   await p.deliver({...view,library:active,report,reopened_task:'saved-library-quality'});
   assert.equal(await p.locator('#rows tr').count(),2);assert.match(await p.locator('#rows').textContent(),/Track a/);assert.match(await p.locator('#rows').textContent(),/Track b/);assert.doesNotMatch(await p.locator('#rows').textContent(),/Track c/);
   assert.equal(await p.locator('#source-badge').textContent(),'历史结果');assert.match(await p.locator('#source-summary').textContent(),/未重新检测/);assert.match(await p.locator('#action-scope').textContent(),/2 个歌单/);
   assert.equal(await p.locator('#choose-playlists').isVisible(),false);assert.equal(await p.locator('#continue-recent').isVisible(),false);assert.equal(await p.locator('#primary').textContent(),'返回当前曲库');assert.equal((await requests(p)).length,2);
   if(scenario.route==='audit'){
    await p.click('#task-history');assert.equal(await p.locator('#rows tr').count(),2);assert.doesNotMatch(await p.locator('#rows').textContent(),/Track c/);
    assert.match(await p.locator('#action-scope').textContent(),/2 个歌单/);assert.equal(await p.locator('#primary').textContent(),'返回当前曲库');assert.equal((await requests(p)).length,2,'history navigation neither re-scans nor drops the original selected scope');
   }
   await p.click('#primary');
   if(current==='cold'){assert.deepEqual((await requests(p)).at(-1),{action:'discover'});await p.deliver({...view,library:scoped(['p2'],['c']),report,reopened_task:'saved-library-quality'});}
   else assert.equal((await requests(p)).length,2,'return to retained scope never scans or rebinds it');
   assert.equal(await p.locator('#rows tr').count(),1);assert.match(await p.locator('#rows').textContent(),/Track c/);assert.equal(await p.locator('#choose-playlists').isVisible(),true);assert.match(await p.locator('#choose-playlists').textContent(),/中文/);
   assert.equal((await requests(p)).some(r=>r.action==='scan_playlists'),false);await p.click('#primary');assert.deepEqual((await requests(p)).at(-1),{action:'scan_playlists',playlists:['p2'],fresh:false});
  },scenario.boot);
 }
 await test('B1 preparation routes keep the same shell and opaque dark surfaces when resized',async p=>{
  for(const size of [{width:1280,height:820},{width:980,height:640},{width:1760,height:1000}]){
   await p.setViewportSize(size);let shell=null;
   for(const route of ['convert','cover','localcheck']){await p.click('#task-'+route);const actual=await p.evaluate(()=>({grid:getComputedStyle(document.querySelector('.workspace')).gridTemplateColumns,body:getComputedStyle(document.body).backgroundColor,panel:getComputedStyle(document.querySelector('.body')).gridTemplateColumns,details:document.querySelector('#item-details').open}));if(shell)assert.deepEqual(actual,shell);else shell=actual;assert.equal(actual.body,'rgb(23, 29, 39)');assert.equal(actual.details,false);}
  }
 });
 await runQualityEvidenceTests();
})().catch(e=>{results.push({name:'runner',status:'FAIL',error:e.stack});}).finally(async()=>{
 if(browser)await browser.close();const failed=results.filter(r=>r.status==='FAIL').length;
 const report={schema:'mixtape.library-playlists-ui-regression.v1',status:failed?'FAIL':'PASS',passed:results.length-failed,failed,native_gui_uat:'NOT_RUN',original_library_write:false,network_requests:0,evidence_inputs:qualityEvidence.evidence_inputs,evidence_screenshots:evidenceScreenshots,quality_negative_inputs:'synthetic_controls',tests:results};
 if(process.argv[2])fs.writeFileSync(process.argv[2],JSON.stringify(report,null,2)+'\n',{flag:'wx'});console.log(JSON.stringify(report));if(failed)process.exitCode=1;
});
