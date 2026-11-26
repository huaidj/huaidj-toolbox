#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Explicit per-user WAV thumbnail registration with SHA-bound CAS restoration.

No machine registration, player association, process-isolation opt-out or media write.
Default preview is read-only. Python 3.11+ (64-bit Windows), stdlib only.
"""
import argparse, copy, ctypes, hashlib, json, os, pathlib, sys, winreg

CLSID = '{C8B9A14F-E005-4C2B-B18E-157AC212136C}'
BASE = r'Software\Classes'
CLASS = BASE + '\\CLSID\\' + CLSID
SERVER = CLASS + r'\InprocServer32'
HOOK = BASE + r'\.wav\shellex\{E357FCCD-A995-4576-B01F-234630154E96}'
TARGETS = [CLASS, SERVER, HOOK]
PARENTS = [BASE + r'\CLSID', BASE + r'\.wav', BASE + r'\.wav\shellex']

def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()

def data_path(value, exists=False):
    path = pathlib.Path(value)
    root = os.environ.get('MIXTAPE_THUMBNAIL_ROOT')
    if not root:
        raise ValueError('MIXTAPE_THUMBNAIL_ROOT is not set: point it at the owned root for the DLL, '
                         'state and test artifacts (example: D:/mixtape-thumbnails)')
    prefix = str(pathlib.Path(root)).rstrip('\\/').lower() + '\\'
    if not path.is_absolute() or not str(path).lower().replace('/', '\\').startswith(prefix):
        raise ValueError('DLL, state and test artifacts must stay under MIXTAPE_THUMBNAIL_ROOT')
    if path.resolve(strict=exists) != path:
        raise ValueError('canonical paths required; no aliases or traversal')
    for parent in [*path.parents, path]:
        if parent.exists() and parent.is_symlink():
            raise ValueError('linked paths refused')
        if parent.exists() and getattr(parent.stat(), 'st_file_attributes', 0) & 0x400:
            raise ValueError('reparse paths refused')
    return path

def snapshot(path):
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER,path,0,winreg.KEY_READ) as key:
            children, values, _ = winreg.QueryInfoKey(key)
            if children > 128 or values > 64:
                raise ValueError('unexpected registration key size')
            result=[]
            for i in range(values):
                name,data,kind=winreg.EnumValue(key,i)
                if isinstance(data,bytes):data={'bytes_hex':data.hex()}
                result.append([name,data,kind])
            return {'exists':True,'values':sorted(result,key=lambda v:v[0]),
                    'children':sorted(winreg.EnumKey(key,i) for i in range(children))}
    except FileNotFoundError:
        return {'exists':False,'values':[],'children':[]}

def expected(values, children=()):
    return {'exists':True,'values':sorted(values,key=lambda v:v[0]),'children':list(children)}

def save_new(path, record):
    with path.open('x',encoding='utf-8') as stream:
        json.dump(record,stream,indent=2)
        stream.write('\n')
        stream.flush();os.fsync(stream.fileno())

def notify():
    # Native Shell association notification; no UI input or global cache deletion.
    ctypes.windll.shell32.SHChangeNotify(0x08000000,0,None,None)

def set_values(path, rows):
    with winreg.CreateKeyEx(winreg.HKEY_CURRENT_USER,path,0,winreg.KEY_SET_VALUE) as key:
        for name,data,kind in rows:
            if isinstance(data,dict):data=bytes.fromhex(data['bytes_hex'])
            winreg.SetValueEx(key,name,0,kind,data)

def install_states(record):
    """Exact states reachable between this tool's ordered registry primitives.

    Accepting arbitrary subsets would also accept another writer's out-of-order
    mutation. Include key creation before values, and partial server value writes.
    v1 backups using the earlier Both threading model remain recoverable.
    """
    absent={'exists':False,'values':[],'children':[]}
    if record.get('schema')!='mixtape.wav-thumbnail-registration.v1' or record.get('targets')!=TARGETS:
        raise ValueError('wrong registration state')
    if (set(record.get('before',{}))!=set(TARGETS) or
        set(record.get('installed',{}))!=set(TARGETS) or
        set(record.get('parents_before',{}))!=set(PARENTS)):
        raise ValueError('state scope differs')
    for group in ('before','installed','parents_before'):
        for value in record[group].values():
            if (not isinstance(value,dict) or set(value)!= {'exists','values','children'} or
                not isinstance(value['exists'],bool) or not isinstance(value['values'],list) or
                not isinstance(value['children'],list) or len(value['values'])>64 or len(value['children'])>128 or
                any(not isinstance(row,list) or len(row)!=3 or not isinstance(row[0],str) or
                    type(row[2]) is not int for row in value['values']) or
                any(not isinstance(child,str) for child in value['children'])):
                raise ValueError('invalid registry snapshot state')
            names=[row[0] for row in value['values']]
            if (names!=sorted(set(names)) or value['children']!=sorted(set(value['children'])) or
                (not value['exists'] and (value['values'] or value['children']))):
                raise ValueError('invalid registry snapshot state')
    if record['before'][CLASS]!=absent or record['before'][SERVER]!=absent:
        raise ValueError('foreign prior class in backup')
    old=record['before'][HOOK]
    if old['children'] or any(row[0]=='' and (row[2]!=winreg.REG_SZ or not isinstance(row[1],str)) for row in old['values']):
        raise ValueError('unexpected prior hook state')
    server=record['installed'][SERVER]
    threading=next((row[1] for row in server['values'] if row[0]=='ThreadingModel'),None)
    if threading not in ('Apartment','Both'):
        raise ValueError('unexpected threading state')
    prescribed={CLASS:expected([['','坏DJ工具箱 WAV artwork',winreg.REG_SZ]],['InprocServer32']),
                SERVER:expected([['',record['dll'],winreg.REG_SZ],['ThreadingModel',threading,winreg.REG_SZ]]),
                HOOK:expected([row for row in old['values'] if row[0]!='']+[['',CLSID,winreg.REG_SZ]])}
    if record['installed']!=prescribed:raise ValueError('installed state differs from owned registration')
    state=copy.deepcopy(record['before']);states=[copy.deepcopy(state)]
    state[CLASS]=expected([]);states.append(copy.deepcopy(state))
    state[CLASS]=expected(prescribed[CLASS]['values']);states.append(copy.deepcopy(state))
    state[CLASS]['children']=['InprocServer32']
    state[SERVER]=expected([]);states.append(copy.deepcopy(state))
    state[SERVER]=expected([['',record['dll'],winreg.REG_SZ]]);states.append(copy.deepcopy(state))
    state[SERVER]=copy.deepcopy(prescribed[SERVER]);states.append(copy.deepcopy(state))
    if not old['exists']:
        state[HOOK]=expected([]);states.append(copy.deepcopy(state))
    state[HOOK]=copy.deepcopy(prescribed[HOOK]);states.append(copy.deepcopy(state))
    return states

def restore(record):
    allowed=install_states(record)
    current={key:snapshot(key) for key in TARGETS}
    if current not in allowed:
        raise ValueError('registration changed; CAS restoration refused: no owned transaction prefix')
    changed=False
    def unchanged():
        if any(snapshot(key)!=current[key] for key in TARGETS):
            raise ValueError('registration changed during recovery; CAS restoration refused')
    old=record['before'][HOOK]
    if current[HOOK]!=old:
        unchanged()
        if old['exists']:
            with winreg.OpenKey(winreg.HKEY_CURRENT_USER,HOOK,0,winreg.KEY_SET_VALUE) as handle:
                old_default=next((row for row in old['values'] if row[0]==''),None)
                if old_default is None:winreg.DeleteValue(handle,'')
                else:winreg.SetValueEx(handle,'',0,old_default[2],old_default[1])
        else:winreg.DeleteKey(winreg.HKEY_CURRENT_USER,HOOK)
        current[HOOK]=copy.deepcopy(old);changed=True
    if current[SERVER]['exists']:
        unchanged();winreg.DeleteKey(winreg.HKEY_CURRENT_USER,SERVER)
        current[SERVER]=copy.deepcopy(record['before'][SERVER])
        current[CLASS]['children']=[];changed=True
    if current[CLASS]['exists']:
        unchanged();winreg.DeleteKey(winreg.HKEY_CURRENT_USER,CLASS)
        current[CLASS]=copy.deepcopy(record['before'][CLASS]);changed=True
    for key in reversed(PARENTS):
        if not record['parents_before'][key]['exists']:
            parent=snapshot(key)
            if parent['exists'] and not parent['values'] and not parent['children']:
                unchanged()
                winreg.DeleteKey(winreg.HKEY_CURRENT_USER,key)
                changed=True
    for key in TARGETS:
        if snapshot(key)!=record['before'][key]:raise ValueError('restore readback differs: '+key)
    if changed:notify()

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('mode',choices=['preview','install','restore'])
    parser.add_argument('--dll')
    parser.add_argument('--sha256')
    parser.add_argument('--state',required=True,help='new state JSON backup under MIXTAPE_THUMBNAIL_ROOT, or an existing backup for restore')
    args=parser.parse_args()
    if ctypes.sizeof(ctypes.c_void_p)!=8:raise ValueError('64-bit Windows Python required')
    state_path=data_path(args.state,exists=args.mode=='restore')
    if args.mode=='restore':
        record=json.loads(state_path.read_text(encoding='utf-8'))
        if record.get('schema')!='mixtape.wav-thumbnail-registration.v1' or record.get('targets')!=TARGETS:
            raise ValueError('wrong registration state')
        if set(record['before'])!=set(TARGETS) or set(record['installed'])!=set(TARGETS):
            raise ValueError('state scope differs')
        # State is local restoration evidence, not permission to mutate arbitrary keys.
        if record['before'][CLASS]['exists'] or record['before'][SERVER]['exists']:
            raise ValueError('foreign prior class in backup')
        dll=data_path(record['dll'],exists=True)
        if digest(dll)!=record['dll_sha256']:raise ValueError('registered DLL SHA changed')
        receipt_path=pathlib.Path(str(state_path)+'.restored.json')
        receipt={'schema':'mixtape.wav-thumbnail-restored.v1','status':'RESTORED',
                 'backup_sha256':digest(state_path),'targets':TARGETS,
                 'after':record['before'],'player_association_changed':False}
        receipt_exists=receipt_path.exists()
        if receipt_exists:
            data_path(str(receipt_path),exists=True)
            if json.loads(receipt_path.read_text(encoding='utf-8'))!=receipt:
                raise ValueError('restoration receipt differs; preserve it')
        restore(record)
        if not receipt_exists:save_new(receipt_path,receipt)
        print(json.dumps({'status':'RESTORED','source_write':False,'player_association_changed':False}))
        return
    if not args.dll or not args.sha256:raise ValueError('--dll and exact --sha256 required')
    dll=data_path(args.dll,exists=True)
    if dll.suffix.lower()!='.dll' or digest(dll)!=args.sha256:raise ValueError('DLL type/SHA differs')
    before={key:snapshot(key) for key in TARGETS}
    if before[CLASS]['exists'] or before[SERVER]['exists']:raise ValueError('class already registered; preserve it')
    old=before[HOOK]
    if old['children']:raise ValueError('unexpected thumbnail registration children')
    if any(row[0]=='' and row[2]!=winreg.REG_SZ for row in old['values']):
        raise ValueError('unexpected prior thumbnail handler value type')
    installed_hook=[r for r in old['values'] if r[0]!='']+[['',CLSID,winreg.REG_SZ]]
    record={'schema':'mixtape.wav-thumbnail-registration.v1','targets':TARGETS,
            'dll':str(dll),'dll_sha256':digest(dll),'before':before,
            'parents_before':{key:snapshot(key) for key in PARENTS},
            'installed':{CLASS:expected([['','坏DJ工具箱 WAV artwork',winreg.REG_SZ]],['InprocServer32']),
                         SERVER:expected([['',str(dll),winreg.REG_SZ],['ThreadingModel','Apartment',winreg.REG_SZ]]),
                         HOOK:expected(installed_hook)},
            'user_only':True,'process_isolation_disabled':False,'player_association_changed':False}
    if args.mode=='preview':
        print(json.dumps(record,indent=2));return
    state_path.parent.mkdir(parents=True,exist_ok=True)
    save_new(state_path,record)
    if any(snapshot(key)!=before[key] for key in TARGETS):raise ValueError('registry changed after preview; no writes')
    # Backup is durable before activation. Recover only exact owned write prefixes;
    # unknown concurrent changes retain the backup and refuse destructive guessing.
    try:
        set_values(CLASS,record['installed'][CLASS]['values'])
        set_values(SERVER,record['installed'][SERVER]['values'])
        set_values(HOOK,[['',CLSID,winreg.REG_SZ]])
        if any(snapshot(key)!=record['installed'][key] for key in TARGETS):raise ValueError('activation readback differs')
        notify()
        save_new(pathlib.Path(str(state_path)+'.active.json'),{'status':'ACTIVE','backup_sha256':digest(state_path),
                 'readback':{key:snapshot(key) for key in TARGETS}})
        print(json.dumps({'status':'ACTIVE','user_only':True,'process_isolation_disabled':False,
                          'player_association_changed':False,'source_write':False}))
    except BaseException as error:
        recovery_error=None
        try:restore(record)
        except Exception as refused:recovery_error=str(refused)
        save_new(pathlib.Path(str(state_path)+'.failed.json'),{
                 'status':'FAILED_RESTORED' if recovery_error is None else 'FAILED_RECOVERY_REQUIRED',
                 'error':str(error),'recovery_error':recovery_error,'backup_sha256':digest(state_path),
                 'readback':{key:snapshot(key) for key in TARGETS}})
        raise

if __name__=='__main__':
    try:main()
    except Exception as error:
        print(json.dumps({'error':str(error),'source_write':False}),file=sys.stderr)
        sys.exit(2)
