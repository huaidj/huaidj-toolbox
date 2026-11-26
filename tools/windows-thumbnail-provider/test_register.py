# SPDX-License-Identifier: GPL-3.0-or-later
"""Registry transaction regression tests; all registry state is in memory."""
import copy, importlib.util, pathlib, sys, types, unittest

fake=types.SimpleNamespace(HKEY_CURRENT_USER=1,KEY_READ=1,KEY_SET_VALUE=2,REG_SZ=1)
sys.modules['winreg']=fake
spec=importlib.util.spec_from_file_location('huaidj_registration_under_test',pathlib.Path(__file__).with_name('register.py'))
registration=importlib.util.module_from_spec(spec);spec.loader.exec_module(registration)
r=registration
ABSENT={'exists':False,'values':[],'children':[]}

class RegistryRecovery(unittest.TestCase):
    def setUp(self):
        self.values={};self.writes=[];self.notifications=0
        r.snapshot=lambda key:copy.deepcopy(self.values.get(key,ABSENT))
        r.notify=lambda:setattr(self,'notifications',self.notifications+1)
        fake.OpenKey=lambda root,key,*args:self.open_key(key)
        fake.DeleteKey=lambda root,key:self.delete_key(key)
        fake.SetValueEx=lambda key,name,reserved,kind,data:self.set_value(key,name,data,kind)
        fake.DeleteValue=lambda key,name:self.delete_value(key,name)

    def record(self,old=None):
        prior=copy.deepcopy(ABSENT if old is None else old)
        dll=r'D:\owned-test-Root\Component\HuaiDJWavThumbnail.dll'
        return {'schema':'mixtape.wav-thumbnail-registration.v1','targets':r.TARGETS,
                'dll':dll,'dll_sha256':'a'*64,
                'before':{r.CLASS:copy.deepcopy(ABSENT),r.SERVER:copy.deepcopy(ABSENT),r.HOOK:prior},
                'parents_before':{key:copy.deepcopy(ABSENT) for key in r.PARENTS},
                'installed':{r.CLASS:r.expected([['','坏DJ工具箱 WAV artwork',1]],['InprocServer32']),
                             r.SERVER:r.expected([['',dll,1],['ThreadingModel','Apartment',1]]),
                             r.HOOK:r.expected([row for row in prior['values'] if row[0]!='']+[['',r.CLSID,1]])}}

    def load(self,state):self.values=copy.deepcopy(state)
    def interrupted_states(self,record):
        # Independent fixtures for the actual Winreg boundaries, not generated
        # by the production recognizer being tested.
        before=copy.deepcopy(record['before']);states=[copy.deepcopy(before)]
        before[r.CLASS]=r.expected([]);states.append(copy.deepcopy(before))
        before[r.CLASS]=r.expected([['','坏DJ工具箱 WAV artwork',1]]);states.append(copy.deepcopy(before))
        before[r.CLASS]['children']=['InprocServer32'];before[r.SERVER]=r.expected([]);states.append(copy.deepcopy(before))
        before[r.SERVER]=r.expected([['',record['dll'],1]]);states.append(copy.deepcopy(before))
        before[r.SERVER]=r.expected([['',record['dll'],1],['ThreadingModel','Apartment',1]]);states.append(copy.deepcopy(before))
        if not before[r.HOOK]['exists']:
            before[r.HOOK]=r.expected([]);states.append(copy.deepcopy(before))
        before[r.HOOK]=copy.deepcopy(record['installed'][r.HOOK]);states.append(copy.deepcopy(before))
        return states
    def open_key(self,key):
        if not r.snapshot(key)['exists']:raise FileNotFoundError(key)
        class Handle:
            def __enter__(inner):return key
            def __exit__(inner,*args):return False
        return Handle()
    def delete_key(self,key):
        current=r.snapshot(key)
        if not current['exists']:raise FileNotFoundError(key)
        if current['children']:raise OSError('key has children')
        self.writes.append(('delete-key',key));self.values.pop(key,None)
        parent,child=key.rsplit('\\',1)
        if parent in self.values:
            self.values[parent]['children']=[value for value in self.values[parent]['children'] if value!=child]
    def set_value(self,key,name,data,kind):
        if isinstance(data,bytes):data={'bytes_hex':data.hex()}
        state=self.values[key];state['values']=[row for row in state['values'] if row[0]!=name]+[[name,data,kind]]
        state['values'].sort(key=lambda row:row[0]);self.writes.append(('set-value',key,name))
    def delete_value(self,key,name):
        state=self.values[key]
        if not any(row[0]==name for row in state['values']):raise FileNotFoundError(name)
        state['values']=[row for row in state['values'] if row[0]!=name];self.writes.append(('delete-value',key,name))

    def test_each_interrupted_install_prefix_restores_prior_state(self):
        records=[self.record(),self.record(r.expected([['','OriginalProvider',1],['Owner','keep',1],['Binary',{'bytes_hex':'00ff'},3]])),
                 self.record(r.expected([['Owner','keep',1]]))]
        for record in records:
            for state in self.interrupted_states(record):
                with self.subTest(old=record['before'][r.HOOK],prefix=state):
                    self.load(state);self.writes=[];r.restore(record)
                    self.assertEqual({key:r.snapshot(key) for key in r.TARGETS},record['before'])

    def test_already_restored_state_performs_no_writes(self):
        record=self.record();self.load(record['before']);r.restore(record)
        self.assertEqual(self.writes,[]);self.assertEqual(self.notifications,0)

    def test_external_change_at_any_target_refuses_before_any_write(self):
        record=self.record()
        for target in r.TARGETS:
            with self.subTest(target=target):
                self.load(record['installed']);self.writes=[]
                self.values[target]['values'].append(['ForeignOwner','preserve',1])
                before=copy.deepcopy(self.values)
                with self.assertRaisesRegex(ValueError,'CAS'):r.restore(record)
                self.assertEqual(self.writes,[]);self.assertEqual(self.values,before)

    def test_external_child_refuses_before_any_write(self):
        record=self.record();self.load(record['installed']);self.values[r.CLASS]['children'].append('ForeignChild')
        before=copy.deepcopy(self.values)
        with self.assertRaisesRegex(ValueError,'CAS'):r.restore(record)
        self.assertEqual(self.writes,[]);self.assertEqual(self.values,before)

    def test_out_of_order_state_is_not_owned_install_prefix(self):
        record=self.record();self.load(record['before']);self.values[r.HOOK]=copy.deepcopy(record['installed'][r.HOOK])
        with self.assertRaisesRegex(ValueError,'CAS'):r.restore(record)
        self.assertEqual(self.writes,[])

    def test_backup_cannot_redefine_owned_server_values(self):
        record=self.record();record['installed'][r.SERVER]['values'][0][1]=r'C:\Foreign.dll'
        self.load(record['installed'])
        with self.assertRaisesRegex(ValueError,'state'):r.restore(record)
        self.assertEqual(self.writes,[])

    def test_backup_scope_is_checked_before_writes(self):
        record=self.record();record['parents_before']['ForeignKey']=copy.deepcopy(ABSENT)
        self.load(record['installed'])
        with self.assertRaisesRegex(ValueError,'scope'):r.restore(record)
        self.assertEqual(self.writes,[])

    def test_prior_foreign_class_is_rejected(self):
        record=self.record();record['before'][r.CLASS]=r.expected([['','ForeignClass',1]])
        self.load(record['installed'])
        with self.assertRaisesRegex(ValueError,'foreign'):r.restore(record)
        self.assertEqual(self.writes,[])

    def test_legacy_both_threading_backup_is_supported(self):
        record=self.record();record['installed'][r.SERVER]['values'][1][1]='Both'
        self.load(record['installed']);r.restore(record)
        self.assertEqual({key:r.snapshot(key) for key in r.TARGETS},record['before'])

    def test_foreign_new_parent_sibling_is_preserved(self):
        record=self.record();self.load(record['installed'])
        parent=r.PARENTS[-1];self.values[parent]=r.expected([['ForeignOwner','keep',1]],['foreign',r.HOOK.rsplit('\\',1)[1]])
        r.restore(record)
        self.assertEqual(self.values[parent],r.expected([['ForeignOwner','keep',1]],['foreign']))

    def test_foreign_change_during_recovery_stops_before_next_delete(self):
        record=self.record(r.expected([['','PreviousProvider',1]]));self.load(record['installed'])
        actual_set=fake.SetValueEx
        def changed(key,name,reserved,kind,data):
            actual_set(key,name,reserved,kind,data)
            self.values[r.SERVER]['values'].append(['ForeignOwner','keep',1])
        fake.SetValueEx=changed
        with self.assertRaisesRegex(ValueError,'CAS'):r.restore(record)
        self.assertEqual(r.snapshot(r.HOOK),record['before'][r.HOOK])
        self.assertTrue(r.snapshot(r.SERVER)['exists']);self.assertTrue(r.snapshot(r.CLASS)['exists'])
        self.assertNotIn(('delete-key',r.SERVER),self.writes)

    def test_invalid_parent_snapshot_is_rejected_before_target_writes(self):
        record=self.record();record['parents_before'][r.PARENTS[0]]={}
        self.load(record['installed'])
        with self.assertRaisesRegex(ValueError,'state'):r.restore(record)
        self.assertEqual(self.writes,[])

if __name__=='__main__':unittest.main(verbosity=2)
