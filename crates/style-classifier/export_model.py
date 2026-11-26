# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 坏DJ工具箱 contributors
"""Export the fixed local LAION checkpoint without user audio or network access.

Prompt vectors carry the official Discogs-400 taxonomy (classes.json,
`mixtape.style-prompts.v1`). Only plain class-name strings are taken from the
MTG Discogs-400 dataset naming; no Essentia code, weights or resources are
included. See THIRD_PARTY_NOTICES.md for provenance and licensing.
"""
import os,pathlib,json,hashlib,argparse
os.environ.update(HF_HUB_OFFLINE='1',TRANSFORMERS_OFFLINE='1')
import numpy as np,torch,transformers,onnx
from transformers import ClapModel,ClapProcessor
REVISION='a0b4534a14f58e20944452dff00a22a06ce629d1'
SHA='5c289311f4a030d768af7ffbfdecd01b008aa64824211899a4e59f4f9d154fd1'
TAXONOMY='Discogs-400'
def sha(path):
    with path.open('rb') as f:return hashlib.file_digest(f,'sha256').hexdigest()
def save(path,value):
    with path.open('x',encoding='utf-8') as f:json.dump(value,f,ensure_ascii=False,indent=2)
def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--checkpoint-dir',type=pathlib.Path,required=True)
    parser.add_argument('--out',type=pathlib.Path,required=True)
    args=parser.parse_args();checkpoint=args.checkpoint_dir.resolve();out=args.out.resolve()
    assert torch.__version__=='2.6.0+cpu' and transformers.__version__=='4.48.3' and onnx.__version__=='1.17.0','reference_versions_required'
    assert sha(checkpoint/'pytorch_model.bin')==SHA,'checkpoint_hash_mismatch'
    assert not out.exists() and out.parent.is_dir(),'new_output_directory_required'
    out.mkdir();torch.set_num_threads(4);torch.set_num_interop_threads(1)
    model=ClapModel.from_pretrained(checkpoint,local_files_only=True,use_safetensors=False,weights_only=True).eval()
    processor=ClapProcessor.from_pretrained(checkpoint,local_files_only=True)
    vocabulary=json.loads((pathlib.Path(__file__).parent/'classes.json').read_text())
    assert vocabulary['schema']=='mixtape.style-prompts.v1','vocabulary_schema_required'
    assert vocabulary.get('taxonomy')==TAXONOMY and 'Discogs' in vocabulary['source'] and 'authored' not in vocabulary['source'],'official_taxonomy_source_required'
    classes=vocabulary['classes']
    assert len(classes)==400 and len(set(classes))==400 and all('---' in c for c in classes),'discogs400_classes_required'
    prompts=[vocabulary['prompt_template'].format(style=c.split('---',1)[1]) for c in classes]
    with torch.inference_mode():
        inputs=processor(text=prompts,return_tensors='pt',padding=True)
        vectors=model.get_text_features(**inputs).numpy()
    assert vectors.shape==(len(classes),512) and np.isfinite(vectors).all()
    save(out/'text-vectors.json',dict(schema='mixtape.clap-text-vectors.v1',classes=classes,prompts=prompts,source_model_revision=REVISION,vectors=vectors.tolist(),scores_are_calibrated_probabilities=False))
    class AudioEncoder(torch.nn.Module):
        def __init__(self,m):super().__init__();self.audio=m.audio_model;self.projection=m.audio_projection
        def forward(self,input_features):
            output=self.audio(input_features=input_features,is_longer=None).pooler_output
            return torch.nn.functional.normalize(self.projection(output),dim=-1)
    encoder=AudioEncoder(model).eval()
    dummy=processor(audios=np.zeros(480000,dtype=np.float32),sampling_rate=48000,return_tensors='pt')['input_features']
    with torch.inference_mode():torch.onnx.export(encoder,(dummy,),str(out/'audio-model.onnx'),input_names=['input_features'],output_names=['audio_embedding'],opset_version=17,do_constant_folding=True,dynamo=False)
    assets=[dict(name=p.name,sha256=sha(p),bytes=p.stat().st_size) for p in [out/'audio-model.onnx',out/'text-vectors.json']]
    save(out/'EXPORT_MANIFEST.json',dict(schema='mixtape.clap-export.v1',model_repository='laion/larger_clap_music',model_revision=REVISION,original_checkpoint_sha256=SHA,upstream_declared_license='Apache-2.0',class_taxonomy=TAXONOMY,class_count=len(classes),assets=assets,modification='Export normalized audio encoder to ONNX opset 17; create DJ prompt vectors over the official Discogs-400 class names; preserve original model card and Apache notice when distributing',input_shape=[1,1,1001,64],output_shape=[1,512],user_audio_required=False,network_used=False,classification_accuracy_accepted=False))
    print(json.dumps(dict(status='PASS',assets=assets)))
if __name__=='__main__':main()
