//! TR-181 objects and commands for `Device.IP.Diagnostics.`,
//! `Device.DNS.Diagnostics.`, and `Device.DeviceInfo.VendorLogFile.{i}.`.

use dot1os_sdk::{Def, Object, Secret, Text, Time, command, object, slow_command};

pub const IP_DIAG: &str = "Device.IP.Diagnostics.";
pub const IP_PING: &str = "Device.IP.Diagnostics.IPPing()";
pub const TRACE_ROUTE: &str = "Device.IP.Diagnostics.TraceRoute()";
pub const DOWNLOAD: &str = "Device.IP.Diagnostics.DownloadDiagnostics()";
pub const UPLOAD: &str = "Device.IP.Diagnostics.UploadDiagnostics()";
pub const IP_LAYER_CAP: &str = "Device.IP.Diagnostics.IPLayerCapacity()";
pub const PACKET_CAPTURE: &str = "Device.PacketCaptureDiagnostics()";
pub const SELF_TEST: &str = "Device.SelfTestDiagnostics()";
pub const NS_LOOKUP: &str = "Device.DNS.Diagnostics.NSLookupDiagnostics()";
pub const VENDOR_LOGS: &str = "Device.DeviceInfo.VendorLogFile.";

object! {
    /// Capability flags under `Device.IP.Diagnostics.`.
    pub status struct IpDiagnostics in "Device.IP.Diagnostics." {
        IPv4PingSupported: bool,
        IPv6PingSupported: bool,
        IPv4TraceRouteSupported: bool,
        IPv6TraceRouteSupported: bool,
        IPv4DownloadDiagnosticsSupported: bool,
        IPv6DownloadDiagnosticsSupported: bool,
        IPv4UploadDiagnosticsSupported: bool,
        IPv6UploadDiagnosticsSupported: bool,
        DownloadTransports: Text<32>,
        UploadTransports: Text<32>,
        DownloadDiagnosticsMaxConnections: u32,
        UploadDiagnosticsMaxConnections: u32,
        IPLayerCapacitySupported: bool,
        IPLayerMaxConnections: u32,
        IPLayerMaxIncrementalResult: u32,
        IPLayerCapSupportedMetrics: Text<64>,
    }
}

object! {
    pub status struct PingInput in "" {
        Interface: Text<256>,
        ProtocolVersion: Text<16>,
        Host: Text<256>,
        NumberOfRepetitions: u32,
        Timeout: u32,
        DataBlockSize: u32,
        DSCP: u32,
    }
}

object! {
    pub status struct PingOutput in "" {
        Status: Text<64>,
        IPAddressUsed: Text<64>,
        SuccessCount: u32,
        FailureCount: u32,
        AverageResponseTime: u32,
        MinimumResponseTime: u32,
        MaximumResponseTime: u32,
        AverageResponseTimeDetailed: u32,
        MinimumResponseTimeDetailed: u32,
        MaximumResponseTimeDetailed: u32,
    }
}

object! {
    pub status struct TraceInput in "" {
        Interface: Text<256>,
        ProtocolVersion: Text<16>,
        Host: Text<256>,
        NumberOfTries: u32,
        Timeout: u32,
        DataBlockSize: u32,
        DSCP: u32,
        MaxHopCount: u32,
    }
}

object! {
    pub status struct TraceOutput in "" {
        Status: Text<64>,
        IPAddressUsed: Text<64>,
        ResponseTime: u32,
    }
}

object! {
    pub status struct RouteHop in "RouteHops.{i}." {
        Host: Text<256>,
        HostAddress: Text<64>,
        ErrorCode: u32,
        RTTimes: Text<64>,
    }
}

object! {
    pub status struct DownloadInput in "" {
        Interface: Text<256>,
        DownloadURL: Text<256>,
        DSCP: u32,
        ProtocolVersion: Text<16>,
        NumberOfConnections: u32,
        TimeBasedTestDuration: u32,
    }
}

object! {
    pub status struct DownloadOutput in "" {
        Status: Text<64>,
        IPAddressUsed: Text<64>,
        ROMTime: Time,
        BOMTime: Time,
        EOMTime: Time,
        TCPOpenRequestTime: Time,
        TCPOpenResponseTime: Time,
        TestBytesReceived: u64,
        TotalBytesReceived: u64,
        TotalBytesSent: u64,
    }
}

object! {
    pub status struct UploadInput in "" {
        Interface: Text<256>,
        UploadURL: Text<256>,
        DSCP: u32,
        TestFileLength: u64,
        ProtocolVersion: Text<16>,
        NumberOfConnections: u32,
        TimeBasedTestDuration: u32,
    }
}

object! {
    pub status struct UploadOutput in "" {
        Status: Text<64>,
        IPAddressUsed: Text<64>,
        ROMTime: Time,
        BOMTime: Time,
        EOMTime: Time,
        TCPOpenRequestTime: Time,
        TCPOpenResponseTime: Time,
        TestBytesSent: u64,
        TotalBytesReceived: u64,
        TotalBytesSent: u64,
    }
}

object! {
    pub status struct NsInput in "" {
        Interface: Text<256>,
        HostName: Text<256>,
        DNSServer: Text<256>,
        Timeout: u32,
        NumberOfRepetitions: u32,
    }
}

object! {
    pub status struct NsOutput in "" {
        Status: Text<64>,
        SuccessCount: u32,
    }
}

object! {
    pub status struct NsResult in "Result.{i}." {
        Status: Text<64>,
        AnswerType: Text<32>,
        HostNameReturned: Text<256>,
        IPAddresses: Text<256>,
        DNSServerIP: Text<64>,
        ResponseTime: u32,
    }
}

object! {
    /// Bounded in-memory log buffer for one manager or app.
    pub status struct VendorLogFile in "Device.DeviceInfo.VendorLogFile.{i}." by Alias {
        Alias: Text<64>,
        Name: Text<64>,
        MaximumSize: u32,
        Persistent: bool,
        Content as "X_ISPX-CO_Content": Text<16384>,
    }
}

object! {
    pub status struct LogUploadInput in "" {
        URL: Text<256>,
        Username: Text<128>,
        Password: Secret<128>,
        CABundle: Text<8192>,
    }
}

object! {
    pub status struct SelfTestOutput in "" {
        Status: Text<64>,
        Results: Text<2048>,
    }
}

object! {
    pub status struct CaptureInput in "" {
        Interface: Text<256>,
        Format: Text<16>,
        Duration: u32,
        PacketCount: u32,
        ByteCount: u32,
        FileTarget: Text<256>,
        FilterExpression: Text<256>,
        Username: Text<128>,
        Password: Secret<128>,
    }
}

object! {
    pub status struct CaptureOutput in "" {
        Status: Text<64>,
    }
}

object! {
    pub status struct CaptureResult in "PacketCaptureResult.{i}." {
        FileLocation: Text<256>,
        StartTime: Time,
        EndTime: Time,
        Count: u32,
    }
}

object! {
    pub status struct CapacityInput in "" {
        Interface: Text<256>,
        Role: Text<16>,
        Host: Text<256>,
        Port: u32,
        ProtocolVersion: Text<16>,
        DSCP: u32,
        UDPPayloadMax: u32,
        TestType: Text<16>,
        IPDVEnable: bool,
        IPRREnable: bool,
        RIPREnable: bool,
        NumberTestSubIntervals: u32,
        TestSubInterval: u32,
        StatusFeedbackInterval: u32,
        StartSendingRate: u32,
        RateAdjAlgorithm: Text<4>,
        LowerThresh: u32,
        UpperThresh: u32,
        SeqErrThresh: u32,
        HighSpeedDelta: u32,
        HSpeedThresh: u32,
    }
}

object! {
    pub status struct CapacityOutput in "" {
        Status: Text<64>,
        StatusCode: u32,
        StatusMessage: Text<256>,
        BOMTime: Time,
        EOMTime: Time,
        TmaxUsed: u32,
        TestInterval: u32,
        ActiveFlows: u32,
        MaxIPLayerCapacity: Text<32>,
        TimeOfMax: Time,
        MaxETHCapacityNoFCS: Text<32>,
        MaxETHCapacityWithFCS: Text<32>,
        MaxETHCapacityWithFCSVLAN: Text<32>,
        LossRatioAtMax: Text<32>,
        RTTRangeAtMax: Text<32>,
        PDVRangeAtMax: Text<32>,
        ReorderedRatioAtMax: Text<32>,
        ReplicatedRatioAtMax: Text<32>,
        RTTMinAtMax: Text<32>,
        RTTMaxAtMax: Text<32>,
        IPLayerCapacitySummary: Text<32>,
        LossRatioSummary: Text<32>,
        RTTRangeSummary: Text<32>,
        PDVRangeSummary: Text<32>,
        MinRTTSummary: Text<32>,
        ReorderedRatioSummary: Text<32>,
        ReplicatedRatioSummary: Text<32>,
    }
}

object! {
    pub status struct CapacityIncremental in "IncrementalResult.{i}." {
        IPLayerCapacity: Text<32>,
        TimeOfSubInterval: Time,
        LossRatio: Text<32>,
        RTTRange: Text<32>,
        PDVRange: Text<32>,
        ReorderedRatio: Text<32>,
        ReplicatedRatio: Text<32>,
    }
}

/// All TR-181 definitions owned by `diag`.
pub fn defs() -> Vec<Def> {
    let mut out = IpDiagnostics::defs();
    out.push(command(IP_PING, &PingInput::defs(), &PingOutput::defs()));
    out.push(command(TRACE_ROUTE, &TraceInput::defs(), &[TraceOutput::defs(), RouteHop::defs()].concat()));
    out.push(slow_command(DOWNLOAD, &DownloadInput::defs(), &DownloadOutput::defs(), 300));
    out.push(slow_command(UPLOAD, &UploadInput::defs(), &UploadOutput::defs(), 300));
    out.push(slow_command(
        IP_LAYER_CAP,
        &CapacityInput::defs(),
        &[CapacityOutput::defs(), CapacityIncremental::defs()].concat(),
        120,
    ));
    out.push(slow_command(
        PACKET_CAPTURE,
        &CaptureInput::defs(),
        &[CaptureOutput::defs(), CaptureResult::defs()].concat(),
        60,
    ));
    out.push(command(SELF_TEST, &[], &SelfTestOutput::defs()));
    out.push(command(NS_LOOKUP, &NsInput::defs(), &[NsOutput::defs(), NsResult::defs()].concat()));
    out.extend(VendorLogFile::defs());
    out.push(command("Device.DeviceInfo.VendorLogFile.{i}.Upload()", &LogUploadInput::defs(), &[]));
    out
}

/// Initial capability values for `Device.IP.Diagnostics.`.
pub fn capabilities() -> IpDiagnostics {
    IpDiagnostics {
        IPv4PingSupported: true,
        IPv6PingSupported: true,
        IPv4TraceRouteSupported: true,
        IPv6TraceRouteSupported: true,
        IPv4DownloadDiagnosticsSupported: true,
        IPv6DownloadDiagnosticsSupported: true,
        IPv4UploadDiagnosticsSupported: true,
        IPv6UploadDiagnosticsSupported: true,
        DownloadTransports: "HTTP".into(),
        UploadTransports: "HTTP".into(),
        DownloadDiagnosticsMaxConnections: 4,
        UploadDiagnosticsMaxConnections: 4,
        IPLayerCapacitySupported: true,
        IPLayerMaxConnections: 1,
        IPLayerMaxIncrementalResult: 60,
        IPLayerCapSupportedMetrics: "IPLR,Sampled_RTT,IPDV,IPRR,RIPR".into(),
    }
}
