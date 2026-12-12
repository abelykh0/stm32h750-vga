//! Unit tests for the Qbus implementation.

#[cfg(test)]
mod tests {
    use super::{
        clock_tick, iopageW, pending_interrupt, reset_devices, take_clock_restart,
        Qbus, ACCESS_READ, ACCESS_WRITE, ACCESS_WRITE_BYTE, CLOCK_PRIORITY, CLOCK_VECTOR,
        KW11L_CSR, KW11L_DONE, KW11L_IE,
        DL11_RBUF, DL11_RCSR, DL11_RCSR_DONE, DL11_RCSR_IE,
        DL11_TTO_PRIORITY, DL11_TTO_VECTOR, DL11_XBUF, DL11_XCSR, DL11_XCSR_IE, DVK2_KMD_BASE,
        INTERRUPT_PRIORITY_LEVEL, INTERRUPT_VECTOR, IOPAGE_BASE,
    };

    #[test]
    fn clock_interrupt_has_priority_and_reset_clears_it() {
        reset_devices();
        let _ = take_clock_restart();

        assert_eq!(pending_interrupt(), None);
        assert_eq!(iopageW(KW11L_IE as i32, KW11L_CSR, ACCESS_WRITE), 0);
        assert_eq!(
            iopageW(0o100, DVK2_KMD_BASE, ACCESS_WRITE),
            0
        );
        assert_eq!(
            pending_interrupt(),
            Some((INTERRUPT_PRIORITY_LEVEL, INTERRUPT_VECTOR))
        );

        clock_tick();
        assert_eq!(
            pending_interrupt(),
            Some((CLOCK_PRIORITY, CLOCK_VECTOR))
        );

        reset_devices();
        assert_eq!(pending_interrupt(), None);
        assert!(take_clock_restart());
        assert!(!take_clock_restart());
    }

    #[test]
    fn models_kw11l_clock_status_and_interrupt_enable() {
        let mut bus = Qbus::dvk2();
        assert_eq!(bus.read(KW11L_CSR, ACCESS_READ), Some(0));

        // A tick sets CLOCK, but does not interrupt while IE is clear.
        bus.clock_tick();
        assert_eq!(bus.pending_interrupt(), None);
        assert_eq!(bus.read(KW11L_CSR, ACCESS_READ), Some(KW11L_DONE));

        // Enabling IE takes effect on the next line-clock edge.
        assert!(bus.write(KW11L_CSR, KW11L_IE, ACCESS_WRITE));
        assert_eq!(bus.read(KW11L_CSR, ACCESS_READ), Some(KW11L_IE));
        bus.clock_tick();
        assert_eq!(bus.pending_interrupt(), Some((CLOCK_PRIORITY, CLOCK_VECTOR)));
        assert_eq!(
            bus.read(KW11L_CSR, ACCESS_READ),
            Some(KW11L_DONE | KW11L_IE)
        );
        assert_eq!(bus.pending_interrupt(), None);

        // Interrupt acknowledge clears the request, not the CLOCK status bit.
        bus.clock_tick();
        bus.acknowledge_clock_interrupt();
        assert_eq!(bus.pending_interrupt(), None);
        assert_eq!(
            bus.read(KW11L_CSR, ACCESS_READ),
            Some(KW11L_DONE | KW11L_IE)
        );

        // Disabling IE suppresses subsequent clock interrupts.
        assert!(bus.write(KW11L_CSR, 0, ACCESS_WRITE));
        bus.clock_tick();
        assert_eq!(bus.pending_interrupt(), None);
        assert_eq!(bus.read(KW11L_CSR, ACCESS_READ), Some(KW11L_DONE));
    }

    #[test]
    fn validates_configured_register_window() {
        assert!(Qbus::new(IOPAGE_BASE).is_some());
        assert!(Qbus::new(IOPAGE_BASE + 1).is_none());
        assert!(Qbus::new(IOPAGE_BASE - 4).is_none());
        assert!(Qbus::new(IOPAGE_BASE + 0o20000 - 2).is_none());
    }

    #[test]
    fn dispatches_control_and_data_registers() {
        let mut bus = Qbus::new(DVK2_KMD_BASE).unwrap();

        assert_eq!(bus.read(DVK2_KMD_BASE, ACCESS_READ), Some(0o40));
        assert_eq!(bus.read(DVK2_KMD_BASE + 2, ACCESS_READ), Some(0));

        assert!(bus.write(DVK2_KMD_BASE, 0o100, ACCESS_WRITE));
        assert_eq!(bus.pending_interrupt(), Some((5, 0o170)));
        assert!(bus.write(DVK2_KMD_BASE, 0o101, ACCESS_WRITE));
        assert_eq!(bus.pending_interrupt(), None);
        assert!(bus.write(DVK2_KMD_BASE + 2, 0x1234, ACCESS_WRITE));
        assert_eq!(bus.read(DVK2_KMD_BASE + 2, ACCESS_READ), Some(0x1234));

        assert_eq!(bus.read(DVK2_KMD_BASE + 4, ACCESS_READ), None);
        assert!(!bus.write(DVK2_KMD_BASE + 4, 0, ACCESS_WRITE));
    }

    #[test]
    fn models_dl11_transmitter_and_console_queue() {
        let mut bus = Qbus::dvk2();
        assert_eq!(bus.read(DL11_XCSR, ACCESS_READ), Some(DL11_XCSR_DONE));
        assert!(bus.write(DL11_XCSR, 0o100, ACCESS_WRITE));
        assert_eq!(bus.pending_interrupt(), Some((DL11_TTO_PRIORITY, DL11_TTO_VECTOR)));
        assert!(bus.write(DL11_XBUF, b'A' as u16, ACCESS_WRITE));
        assert_eq!(bus.read(DL11_XCSR, ACCESS_READ), Some(0o100));
        assert_eq!(bus.pending_interrupt(), None);
        // Back-to-back guest writes must be retained rather than lost.
        assert!(bus.write(DL11_XBUF, b'B' as u16, ACCESS_WRITE));
        assert_eq!(bus.read(DL11_XCSR, ACCESS_READ), Some(0o100));
        assert_eq!(bus.console_queue[bus.console_tail], b'A');
        assert_eq!(bus.console_queue[(bus.console_tail + 1) & CONSOLE_QUEUE_MASK], b'B');
        assert_eq!(bus.console_head, (bus.console_tail + 2) & CONSOLE_QUEUE_MASK);
    }

    #[test]
    fn dl11_transmit_frame_takes_ten_bit_times_at_configured_baud() {
        let mut bus = Qbus::dvk2();
        assert!(bus.write_at(DL11_XBUF, b'X' as u16, ACCESS_WRITE, 100));
        assert_eq!(bus.read(DL11_XCSR, ACCESS_READ), Some(0));
        assert!(!bus.transmit_frame_complete(500_099));
        assert!(bus.transmit_frame_complete(500_100));
    }

    #[test]
    fn dl11_transmitter_interrupt_is_acknowledged_until_next_completion() {
        let mut bus = Qbus::dvk2();
        assert!(bus.write(DL11_XCSR, DL11_XCSR_IE, ACCESS_WRITE));
        assert_eq!(bus.pending_interrupt(), Some((DL11_TTO_PRIORITY, DL11_TTO_VECTOR)));

        bus.acknowledge_tto_interrupt();
        assert_eq!(bus.pending_interrupt(), None);

        // A new transmit clears the previous request; enabling IE while DONE
        // is clear must not create another request.
        assert!(bus.write(DL11_XBUF, b'X' as u16, ACCESS_WRITE));
        assert_eq!(bus.pending_interrupt(), None);
    }

    #[test]
    fn dl11_receiver_requires_service_poll_and_rbuf_acknowledges_data() {
        let mut bus = Qbus::dvk2();
        assert_eq!(bus.read(DL11_RCSR, ACCESS_READ), Some(0));
        assert!(bus.write(DL11_RCSR, DL11_RCSR_IE, ACCESS_WRITE));

        bus.queue_console_input(b'4');
        bus.queue_console_input(b'5');

        // Host input is not immediately visible in the hardware receiver.
        assert_eq!(bus.read(DL11_RCSR, ACCESS_READ), Some(DL11_RCSR_IE));
        assert_eq!(bus.pending_interrupt(), None);

        bus.poll_console_input(0);
        assert_eq!(bus.pending_interrupt(), Some((4, 0o060)));
        assert_eq!(bus.read(DL11_RCSR, ACCESS_READ), Some(DL11_RCSR_DONE | DL11_RCSR_IE));
        assert_eq!(bus.read(DL11_RBUF, ACCESS_READ), Some(b'4' as u16));
        assert_eq!(bus.pending_interrupt(), None);
        assert_eq!(bus.read(DL11_RCSR, ACCESS_READ), Some(DL11_RCSR_IE));
        assert!(bus.take_tti_poll_reschedule());
        // The next byte is not exposed synchronously with the RBUF read.
        assert_eq!(bus.read(DL11_RCSR, ACCESS_READ), Some(DL11_RCSR_IE));
        assert_eq!(bus.pending_interrupt(), None);

        // CPU acceptance clears the interrupt request, not receiver DONE.
        bus.poll_console_input(1);
        assert_eq!(bus.pending_interrupt(), Some((4, 0o060)));
        bus.acknowledge_tti_interrupt();
        assert_eq!(bus.pending_interrupt(), None);
        assert_eq!(bus.read(DL11_RCSR, ACCESS_READ), Some(DL11_RCSR_DONE | DL11_RCSR_IE));

        // A second RBUF read returns the next byte and clears DONE again.
        assert_eq!(bus.read(DL11_RBUF, ACCESS_READ), Some(b'5' as u16));
        assert_eq!(bus.read(DL11_RCSR, ACCESS_READ), Some(DL11_RCSR_IE));
        assert_eq!(bus.read(DL11_RBUF, ACCESS_READ), Some(b'5' as u16));
    }

    #[test]
    fn dl11_receiver_interrupt_enable_and_disable_follow_simh() {
        let mut bus = Qbus::dvk2();
        bus.queue_console_input(b'A');
        bus.poll_console_input(0);
        assert_eq!(bus.pending_interrupt(), None);

        // Enabling IE with DONE already set requests the receiver interrupt.
        bus.write(DL11_RCSR, DL11_RCSR_IE, ACCESS_WRITE);
        assert_eq!(bus.pending_interrupt(), Some((4, 0o060)));

        // Acknowledge clears the request but leaves DONE and BUF intact.
        bus.acknowledge_tti_interrupt();
        assert_eq!(bus.pending_interrupt(), None);
        assert_eq!(bus.read(DL11_RCSR, ACCESS_READ), Some(DL11_RCSR_DONE | DL11_RCSR_IE));

        // Disabling IE suppresses a subsequent request; RBUF still clears DONE.
        bus.write(DL11_RCSR, 0, ACCESS_WRITE);
        assert_eq!(bus.pending_interrupt(), None);
        assert_eq!(bus.read(DL11_RBUF, ACCESS_READ), Some(b'A' as u16));
        assert_eq!(bus.read(DL11_RCSR, ACCESS_READ), Some(0));
    }

    #[test]
    fn dl11_rbuf_writes_do_not_consume_input() {
        let mut bus = Qbus::dvk2();
        bus.queue_console_input(0xC1);
        bus.poll_console_input(0);
        assert_eq!(bus.read(DL11_RCSR, ACCESS_READ), Some(DL11_RCSR_DONE));
        assert!(bus.write(DL11_RBUF, 0x1234, ACCESS_WRITE));
        assert_eq!(bus.read(DL11_RCSR, ACCESS_READ), Some(DL11_RCSR_DONE));
        assert_eq!(bus.read(DL11_RBUF, ACCESS_READ), Some(0xC1));
    }

    #[test]
    fn follows_upstream_register_selection_for_odd_addresses() {
        let mut bus = Qbus::dvk2();
        assert!(bus.write(DVK2_KMD_BASE + 2, 0x1234, ACCESS_WRITE));
        assert_eq!(bus.read(DVK2_KMD_BASE + 2, ACCESS_READ), Some(0x1234));
        assert_eq!(bus.read(DVK2_KMD_BASE + 3, ACCESS_READ), Some(0x1234));
        assert!(bus.write(DVK2_KMD_BASE + 3, 0x00ab, ACCESS_WRITE_BYTE));
        assert_eq!(bus.read(DVK2_KMD_BASE + 2, ACCESS_READ), Some(0x00ab));
    }
}
