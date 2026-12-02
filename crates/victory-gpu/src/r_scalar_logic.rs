#[derive(Copy,Clone,Debug,PartialEq,Eq)]pub struct Span{pub native:usize,pub allocation:usize,pub byte:u64,pub generation:u64}
#[derive(Copy,Clone,Debug,PartialEq,Eq)]pub struct Position{pub q:usize,pub fence:u64,pub call:u64,pub list:usize,pub seq:u64}
#[derive(Copy,Clone,Debug,PartialEq,Eq)]pub enum Alias{Both,SideOnly,T90Only,Neither,Unknown}
#[cfg(test)]mod tests{use super::*;
fn s(a:usize,f:u64,g:u64)->Span{Span{native:a,allocation:17,byte:f,generation:g}}
fn p()->Position{Position{q:2,fence:1,call:3,list:4,seq:5}}
#[test]fn actual_view_math(){assert_eq!(offset(3,2,16,128),Some(52));assert_eq!(offset(12,2,4,128),Some(52));assert_eq!(offset(3,1,4,128),None);assert_eq!(offset(u64::MAX,2,16,u64::MAX),None);assert_eq!(offset(3,6,16,128),None);}
#[test]fn four_way(){let x=s(9,52,1);let y=s(9,52,2);let z=s(9,56,3);assert_eq!(classify(x,Some(y),Some(y)),Alias::Both);assert_eq!(classify(x,Some(y),Some(z)),Alias::SideOnly);assert_eq!(classify(x,Some(z),Some(y)),Alias::T90Only);assert_eq!(classify(x,Some(z),Some(z)),Alias::Neither);assert_eq!(classify(x,None,Some(z)),Alias::Unknown);assert_eq!(classify(x,Some(s(9,52,0)),Some(y)),Alias::Unknown);assert_eq!(classify(x,Some(Span{allocation:18,..y}),Some(y)),Alias::Unknown);}
#[test]fn no_submit_or_cross_queue(){let a=p();assert!(!before(a,a));assert!(before(a,Position{call:4,..a}));assert!(!before(a,Position{q:3,call:4,..a}));assert!(!before(a,Position{fence:0,call:4,..a}));}
#[test]fn ink_excludes_alpha(){let a=[0u8;16];let mut b=a;b[6]=1;assert_eq!(ink(&a,&b),Some(0));b[9]=4;assert_eq!(ink(&a,&b),Some(1));assert_eq!(ink(&a,&b[..11]),None);}
}
#[cfg(test)]
pub fn offset(first:u64,count:u32,stride:u64,width:u64)->Option<u64>{if !matches!(stride,4|16){return None}let b=first.checked_mul(stride)?;let n=u64::from(count).checked_mul(stride)?;if n<8||b.checked_add(n)?>width{return None}b.checked_add(4)}
pub fn before(a:Position,b:Position)->bool{a.q!=0&&a.q==b.q&&a.fence!=0&&a.fence<=b.fence&&a.call!=0&&(a.call,a.list,a.seq)<(b.call,b.list,b.seq)}
pub fn classify(f:Span,u:Option<Span>,t:Option<Span>)->Alias{let (Some(u),Some(t))=(u,t)else{return Alias::Unknown};if [f,u,t].iter().any(|s|s.allocation==0||s.native==0||s.generation==0||s.byte.checked_add(4).is_none()){return Alias::Unknown}
if [u,t].iter().any(|s|f.native==s.native&&f.allocation!=s.allocation){return Alias::Unknown}let equal=|s:Span|(f.native,f.allocation,f.byte)==(s.native,s.allocation,s.byte);match(equal(u),equal(t)){(true,true)=>Alias::Both,(true,false)=>Alias::SideOnly,(false,true)=>Alias::T90Only,(false,false)=>Alias::Neither}}
pub fn ink(a:&[u8],b:&[u8])->Option<usize>{if a.len()!=b.len()||a.is_empty()||!a.len().is_multiple_of(8){return None}Some(a.chunks_exact(8).zip(b.chunks_exact(8)).filter(|(l,r)|l[..6]!=r[..6]).count())}
pub fn same(f:Span,x:Span)->Option<bool>{if [f,x].iter().any(|v|v.generation==0||v.native==0||v.allocation==0||v.byte.checked_add(4).is_none())||(f.native==x.native&&f.allocation!=x.allocation){None}else{Some(f.native==x.native&&f.allocation==x.allocation&&f.byte==x.byte)}}
#[cfg(test)]#[test]fn partial_side_relation_is_not_a_neither(){let a=Span{native:4,allocation:5,byte:4,generation:2};assert_eq!(same(a,Span{generation:3,..a}),Some(true));assert_eq!(same(a,Span{allocation:88,..a}),None);assert_eq!(same(a,Span{byte:20,..a}),Some(false));}
