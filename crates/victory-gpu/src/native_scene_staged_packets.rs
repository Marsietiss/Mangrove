//! Own already-sealed *whole route* alternatives, not unqualified shader IDs.
//! No execution while staging. Only one producer and that SAME route's consumer
//! can be moved to the host. The host must retain submitted resources to fence.
//! Q must identify BOTH the strongly held real direct queue and its fence.
//! A send error may mean Execute already occurred: never try the other route.

#[must_use]
pub struct Paired<P,C> { native: (P,C) }
impl<P,C> Paired<P,C> {
    pub fn new(native:(P,C))->Self { Self{native} }
    pub fn stage<R>(self, strict:Option<R>)->Prepared<P,C,R> { Prepared{native:self.native,strict} }
}
#[must_use]
pub struct Prepared<P,C,R>{native:(P,C), strict:Option<R>}
#[must_use]
pub struct Sent<C,Q>{consumer:C, queue_fence:Q, signal:u64, strict:bool}

#[derive(Debug,PartialEq)]
pub enum SubmitError<E>{Host(E),NoPositiveSignal,WrongQueueOrFence,OutOfOrder}
impl<P,C,R> Prepared<P,C,R>{
    /// Use under the actual host submit lock. Transfer to ordinary host lifetime
    /// ownership; the callback acknowledges the signal that actually followed Execute.
    /// R is a passive reservation for both command routes, not a recorded SDK call.
    /// Strict recording/materialization is never invoked without the current lease.
    pub fn send_producer<Q,E,L>(self,queue_fence:Q,acquire:impl FnOnce(&R)->Option<L>,materialize:impl FnOnce(R)->Result<(P,C),E>,send:impl FnOnce(P)->Result<u64,E>)->Result<Sent<C,Q>,SubmitError<E>> {
        let lease=self.strict.as_ref().and_then(acquire);
        let strict=lease.is_some();
        let (p,c)=match (self.strict,strict) { (Some(recipe),true)=>materialize(recipe).map_err(SubmitError::Host)?, _=>self.native };
        let signal=send(p).map_err(SubmitError::Host)?;
        drop(lease);
        if signal==0 || signal==u64::MAX {return Err(SubmitError::NoPositiveSignal)}
        Ok(Sent{consumer:c,queue_fence,signal,strict})
    }
}
impl<C,Q:Eq> Sent<C,Q>{
    pub fn strict(&self)->bool { self.strict }
    /// The actual queue/fence must match; next_signal is reserved under its lock,
    /// and may never be a device-removal sentinel.
    pub fn send_consumer<E>(self,q:Q,next_signal:u64,send:impl FnOnce(C)->Result<(),E>)->Result<(),SubmitError<E>>{
        if q!=self.queue_fence{return Err(SubmitError::WrongQueueOrFence)}
        if next_signal<=self.signal || next_signal==u64::MAX{return Err(SubmitError::OutOfOrder)}
        send(self.consumer).map_err(SubmitError::Host)
    }
}
#[cfg(test)] #[path="native_scene_packet_tests.rs"] mod tests;
