//! Generated public fixtures by default; explicitly supplied historical golden
//! vectors remain the independent oracle, separate from a generated round trip.
use dj_audio_bridge::decrypt_stream;
use std::{collections::HashMap,io::{self,Cursor,Read,Seek,SeekFrom,Write},path::PathBuf};
fn fixture(name:&str,kind:&str)->Vec<u8> {
    std::fs::read(std::env::var_os("MIXTAPE_QMC_TEST_FIXTURES").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/synthetic-qmc")).join(format!("{name}_{kind}.bin"))).unwrap()
}
struct ShortRead { data:Cursor<Vec<u8>>, max:usize, largest:usize }
impl Read for ShortRead {
    fn read(&mut self,out:&mut [u8])->io::Result<usize> {
        self.largest=self.largest.max(out.len());
        let n=out.len().min(self.max);self.data.read(&mut out[..n])
    }
}
impl Seek for ShortRead {fn seek(&mut self,p:SeekFrom)->io::Result<u64>{self.data.seek(p)}}
#[test]
fn public_vectors_survive_short_reads_and_all_cipher_segment_boundaries() {
    for name in ["qmc0_static","mflac_map","mgg_map","mflac_rc4","mflac0_rc4"] {
        let mut data=fixture(name,"raw");data.extend(fixture(name,"suffix"));
        let ext=if name.starts_with("qmc0"){"qmc0"}else if name.starts_with("mgg"){"mgg"}else{"mflac"};
        for max in [1,127,128,129,5119,5120,5121,32766,32767,32768,65535,65536,65537] {
            let mut input=ShortRead {data:Cursor::new(data.clone()),max,largest:0};let mut output=Vec::new();
            let receipt=decrypt_stream(&mut input,&mut output,&format!("原图 Été & [DJ].{ext}"),None,&HashMap::new(),||false).unwrap();
            assert_eq!(output,fixture(name,"target"),"{name} / short read {max}");
            assert_eq!(receipt.audio_bytes,output.len() as u64);assert!(input.largest<=65536);
        }
    }
}
#[test]
fn cancellation_before_and_during_stream_does_not_read_all_audio() {
    let data=fixture("qmc0_static","raw").repeat(3);
    let mut input=Cursor::new(data.clone());let mut output=Vec::new();
    assert_eq!(decrypt_stream(&mut input,&mut output,"x.qmc0",None,&HashMap::new(),||true).unwrap_err(),"CANCELLED");
    assert!(output.is_empty());assert_eq!(input.position(),0);
    let mut checks=0; let mut input=Cursor::new(data.clone());
    assert_eq!(decrypt_stream(&mut input,&mut output,"x.qmc0",None,&HashMap::new(),||{checks+=1;checks>3}).unwrap_err(),"CANCELLED");
    assert!(output.len()<=65536 && output.len()<data.len());
}
#[test]
fn output_io_failure_is_reported_and_preserves_input() {
    struct FailWrite;
    impl Write for FailWrite {
        fn write(&mut self,_:&[u8])->io::Result<usize>{Err(io::Error::new(io::ErrorKind::StorageFull,"test quota"))}
        fn flush(&mut self)->io::Result<()>{Ok(())}
    }
    let raw=fixture("qmc0_static","raw");let mut input=Cursor::new(raw.clone());
    assert!(decrypt_stream(&mut input,&mut FailWrite,"x.qmc0",None,&HashMap::new(),||false).unwrap_err().starts_with("OUTPUT_IO:"));
    assert_eq!(input.into_inner(),raw);
}
#[test]
fn truncated_payload_is_reported_after_planning() {
    struct Truncated(Cursor<Vec<u8>>);
    impl Read for Truncated {fn read(&mut self,b:&mut [u8])->io::Result<usize>{
        if self.0.position()==65536 {Ok(0)}else{self.0.read(b)}
    }}
    impl Seek for Truncated {fn seek(&mut self,p:SeekFrom)->io::Result<u64>{self.0.seek(p)}}
    let mut source=Truncated(Cursor::new(fixture("qmc0_static","raw").repeat(3)));let mut output=Vec::new();
    assert!(decrypt_stream(&mut source,&mut output,"x.qmc0",None,&HashMap::new(),||false).unwrap_err().starts_with("INPUT_IO:"));
    assert_eq!(output.len(),65536);
}
#[test]
fn qtag_utf8_validation_is_streamed_even_with_explicit_key() {
    let suffix=fixture("mflac_map","suffix");
    let size=u32::from_le_bytes(suffix[suffix.len()-4..].try_into().unwrap()) as usize;
    let key=std::str::from_utf8(&suffix[suffix.len()-4-size..suffix.len()-4]).unwrap().trim_end_matches('\0');
    let raw=fixture("mflac_map","raw");
    let mut tag=format!("{key},").into_bytes();tag.resize(65535,b'a');tag.extend("é,测试".as_bytes());
    let mut data=raw.clone();data.extend(&tag);data.extend((tag.len() as u32).to_be_bytes());data.extend(b"QTag");
    for supplied in [None,Some(key)] {
        let mut output=Vec::new();
        decrypt_stream(&mut Cursor::new(&data),&mut output,"x.mflac",supplied,&HashMap::new(),||false).unwrap();
        assert_eq!(output,fixture("mflac_map","target"));
    }
    // Invalid metadata is still rejected when an external key supersedes its first field.
    let at=raw.len()+tag.len()-1;data[at]=0xff;
    let mut output=Vec::new();
    assert!(decrypt_stream(&mut Cursor::new(data),&mut output,"x.mflac",Some(key),&HashMap::new(),||false).unwrap_err().contains("QTag encoding"));
    assert!(output.is_empty());
}
