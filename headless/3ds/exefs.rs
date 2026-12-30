// Reverse LZSS used for the executable section of an NCCH image.
use crate::error::{CoreError, CoreResult};

pub fn expand(code:&[u8], limit:usize) -> CoreResult<Vec<u8>> {
    let invalid = || CoreError::Decompression("invalid reverse LZSS stream");
    let n=code.len();
    let footer=code.get(n.checked_sub(8).ok_or_else(invalid)?..).ok_or_else(invalid)?;
    let bounds=u32::from_le_bytes(footer[..4].try_into().unwrap()) as usize;
    let extra=u32::from_le_bytes(footer[4..].try_into().unwrap()) as usize;
    let top=bounds >> 24;
    let bottom=bounds & 0xffffff;
    let mut out=n.checked_add(extra).ok_or_else(invalid)?;
    if top<8 || top>bottom || bottom>n || out>limit {return Err(invalid())}
    let mut buf=vec![0;out];
    buf[..n].copy_from_slice(code);
    let mut pos=n-top;
    let start=n-bottom;
    while pos>start {
        pos-=1;
        let flags=code[pos];
        for bit in (0..8).rev() {
            if pos==start {break}
            if flags & (1<<bit)==0 {
                if out<=start{return Err(invalid())}
                pos-=1;
                out-=1;
                buf[out]=code[pos];
            } else {
                if pos-start<2{return Err(invalid())}
                pos-=2;
                let token=u16::from_le_bytes([code[pos],code[pos+1]]) as usize;
                let distance=(token & 0xfff)+3;
                let length=(token>>12)+3;
                if out-start<length || distance>buf.len()-out{return Err(invalid())}
                for _ in 0..length {
                    out-=1;
                    buf[out]=buf[out+distance];
                }
            }
        }
    }
    if out!=start{return Err(invalid())}
    Ok(buf)
}

#[test]
fn reverse_lzss() {
    let data=[0,0x90,65,66,67,0x10,14,0,0,8,1,0,0,0];
    assert_eq!(expand(&data,15).unwrap(),b"ABCABCABCABCABC");
    assert!(expand(&data,14).is_err());
    assert!(expand(&data[..7],100).is_err());
    let mut bad=data;
    bad[0]=1;
    assert!(expand(&bad,15).is_err());
}
