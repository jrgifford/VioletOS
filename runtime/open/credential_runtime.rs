//! App-bound key ioctls. The kernel-stamped current app supplies the binding;
//! an inherited sys fd cannot select a different owner.
use alloc::string::ToString;
use super::{Runtime, trusted_ui, policy, data, vma::Va, syscall::{EACCES,EFAULT,EINVAL}};
#[path = "../../services/storage/credential/mod.rs"]
mod abi;
use abi::{binding::{authorize,RuntimeCaller,Binding},wire,Origin};

impl Runtime {
    fn credential_binding(&mut self,i:usize,slot:&str)->Option<Binding>{
        if self.quarantined(i) {return None;}
        let pid=self.apps[i].as_ref()?.pid;
        if !trusted_ui::credential_display_ready(pid) {return None;}
        let app=self.apps[i].as_ref()?;
        let origin=match self.profile(i).origin {policy::Origin::Image=>Origin::Image,policy::Origin::Installed=>Origin::Installed,policy::Origin::Other=>Origin::Other};
        let context=RuntimeCaller{
            // Resolve the actual running executable to the currently mounted
            // canonical entrypoint. A libexec/helper keeps its own path.
            owner:&app.owner,program_path:self.started_as(&app.path),digest:&app.digest,origin,pid,
            active_pid:self.foreground.and_then(|f|self.apps[f].as_ref().map(|a|a.pid)),
            focused:self.focused,locked:trusted_ui::locked(),covered:trusted_ui::covers(),
            asleep:self.power.asleep,storage_open:trusted_ui::opened(),cable:trusted_ui::credential_cable(),
        };
        authorize(context,slot).ok()
    }
    pub(super) fn credential_ioctl(&mut self,i:usize,cmd:u32,ptr:Va)->i32{
        let mut frame=match self.rd(i,ptr,abi::APP_FRAME){Some(bytes)=>bytes,None=>return EFAULT};
        let result=(||{
            let n=frame[0] as usize;
            if n==0||n>32||frame[1+n..abi::KEY_START].iter().any(|b|*b!=0){return Err(EINVAL);}
            let slot=core::str::from_utf8(&frame[1..1+n]).map_err(|_|EINVAL)?.to_string();
            let binding=self.credential_binding(i,&slot).ok_or(EACCES)?;
            if binding.origin() == Origin::Installed
                && !self.store.permits_credential(binding.owner(), binding.digest(), &slot) { return Err(EACCES); }
            // An empty ACK is the app's explicit declaration that this
            // slot has no durable wrapper. It may retire only its own
            // declared slot, never obtain a predecessor key.
            if cmd == abi::IOCTL_ACK_MIGRATION && binding.origin() == Origin::Installed
                && frame[abi::KEY_START..].iter().all(|b| *b == 0) {
                if !self.store.is_protected(binding.owner()) { return Err(EACCES); }
                data::credential_call(wire::VAULT_EPOCH, 0, &[], 0).ok_or(EACCES)?;
                if !self.credential_binding(i, &slot).is_some_and(|current| current == binding) { return Err(EACCES); }
                let _lowered = super::sys::Lowered::new();
                if !self.store.acknowledge_credential(&mut data::AppWindow, binding.owner(), binding.digest(), &slot) { return Err(EACCES); }
                abi::wipe(&mut frame);
                return Ok(());
            }
            let mut migration_value = [0u8; wire::REWRAP_BYTES];
            let mut previous = None;
            let (op,value,expected)=match cmd {
                abi::IOCTL_WRAP if frame[abi::SEALED_START..].iter().all(|b|*b==0)=>(wire::VAULT_WRAP,&frame[abi::KEY_START..abi::SEALED_START],abi::SEALED_BYTES),
                abi::IOCTL_UNWRAP if frame[abi::KEY_START..abi::SEALED_START].iter().all(|b|*b==0)=>(wire::VAULT_UNWRAP,&frame[abi::SEALED_START..],abi::KEY_BYTES),
                abi::IOCTL_MIGRATE if binding.origin() == Origin::Installed
                    && frame[abi::KEY_START..abi::SEALED_START].iter().all(|b|*b==0) => {
                    let digest = self.store.previous_credential(binding.owner(), binding.digest(), &slot).ok_or(EACCES)?;
                    migration_value[..32].copy_from_slice(&digest);
                    migration_value[32..].copy_from_slice(&frame[abi::SEALED_START..]);
                    previous = Some(digest);
                    (wire::VAULT_REWRAP, migration_value.as_slice(), abi::SEALED_BYTES)
                },
                abi::IOCTL_ACK_MIGRATION if binding.origin() == Origin::Installed
                    && frame[abi::KEY_START..abi::SEALED_START].iter().all(|b|*b==0) => {
                    (wire::VAULT_VALIDATE, &frame[abi::SEALED_START..], 0)
                },
                _=>return Err(EINVAL),
            };
            let (epoch,_)=data::credential_call(wire::VAULT_EPOCH,0,&[],0).ok_or(EACCES)?;
            let mut packet=[0u8;wire::MAX_REQUEST];
            let n=wire::encode_request(&mut packet,epoch,op,&binding,value).map_err(|_|EINVAL)?;
            abi::wipe(&mut migration_value);
            let result=data::credential_call(op,epoch,&packet[abi::proto::HEAD..n],expected);
            abi::wipe(&mut packet);
            let (_,mut response)=result.ok_or(EACCES)?;
            // Fresh trusted Display confirmation and exact committed release
            // identity immediately before returning a key or a new wrapper.
            let permitted=self.credential_binding(i,&slot).is_some_and(|current|current==binding)
                && (binding.origin() != Origin::Installed || self.store.permits_credential(binding.owner(), binding.digest(), &slot))
                && previous.is_none_or(|digest| self.store.previous_credential(binding.owner(), binding.digest(), &slot) == Some(digest));
            abi::wipe(&mut frame);
            if !permitted {abi::wipe(&mut response);return Err(EACCES);}
            if cmd == abi::IOCTL_ACK_MIGRATION {
                let _lowered = super::sys::Lowered::new();
                if self.store.is_protected(binding.owner())
                    && !self.store.acknowledge_credential(&mut data::AppWindow, binding.owner(), binding.digest(), &slot) {
                    return Err(EACCES);
                }
            } else {
                let at=if cmd==abi::IOCTL_UNWRAP{abi::KEY_START}else{abi::SEALED_START};
                frame[at..at+expected].copy_from_slice(&response);
            }
            abi::wipe(&mut response);
            Ok(())
        })();
        let status=match result {Ok(())=>0,Err(e)=>{abi::wipe(&mut frame);e}};
        let wrote=self.wr(i,ptr,&frame);
        abi::wipe(&mut frame);
        if wrote {status} else {EFAULT}
    }
}
