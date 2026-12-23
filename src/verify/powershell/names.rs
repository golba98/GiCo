//! What GiCo knows about commands, parameters and .NET classes. Names are in
//! lower case.

use std::collections::HashMap;
use std::sync::LazyLock;

const ALIASES: &str = "
% foreach-object
? where-object
ac add-content
cat get-content
cd set-location
cd.. set-location
cd\\ set-location
chdir set-location
clc clear-content
clear clear-host
cli clear-item
clp clear-itemproperty
cls clear-host
clv clear-variable
compare compare-object
copy copy-item
cp copy-item
cpi copy-item
cpp copy-itemproperty
cvpa convert-path
del remove-item
diff compare-object
dir get-childitem
echo write-output
epal export-alias
epcsv export-csv
erase remove-item
fc format-custom
fhx format-hex
fl format-list
foreach foreach-object
ft format-table
fw format-wide
gal get-alias
gc get-content
gci get-childitem
gcm get-command
gcb get-clipboard
gdr get-psdrive
gerr get-error
get-ciminstances get-ciminstance
ghy get-history
gi get-item
gin get-computerinfo
gjb get-job
gl get-location
gm get-member
gmo get-module
gp get-itemproperty
gps get-process
gpv get-itempropertyvalue
group group-object
gsv get-service
gtz get-timezone
gu get-unique
gv get-variable
h get-history
help get-help
history get-history
icm invoke-command
iex invoke-expression
ihy invoke-history
ii invoke-item
ipal import-alias
ipcsv import-csv
ipmo import-module
irm invoke-restmethod
iwr invoke-webrequest
kill stop-process
ls get-childitem
man get-help
md mkdir
measure measure-object
mi move-item
mount new-psdrive
move move-item
mp move-itemproperty
mv move-item
nal new-alias
ndr new-psdrive
ni new-item
nmo new-module
nv new-variable
ogv out-gridview
oh out-host
popd pop-location
ps get-process
pushd push-location
pwd get-location
r invoke-history
rbp remove-psbreakpoint
rcjb receive-job
rd remove-item
rdr remove-psdrive
ren rename-item
ri remove-item
rjb remove-job
rm remove-item
rmdir remove-item
rmo remove-module
rni rename-item
rnp rename-itemproperty
rp remove-itemproperty
rv remove-variable
rvpa resolve-path
sajb start-job
sal set-alias
saps start-process
sasv start-service
sbp set-psbreakpoint
scb set-clipboard
select select-object
set set-variable
shcm show-command
si set-item
sl set-location
sleep start-sleep
sls select-string
sort sort-object
sp set-itemproperty
spjb stop-job
spps stop-process
spsv stop-service
start start-process
stz set-timezone
sv set-variable
tee tee-object
tnc test-netconnection
type get-content
where where-object
wjb wait-job
write write-output
";

/// Only in Windows PowerShell 5.1.
const OLD_ALIASES: &str = "
asnp add-pssnapin
curl invoke-webrequest
epsn export-pssession
etsn enter-pssession
exsn exit-pssession
gbp get-psbreakpoint
gcs get-pscallstack
gsn get-pssession
gsnp get-pssnapin
gwmi get-wmiobject
ipsn import-pssession
ise powershell_ise.exe
iwmi invoke-wmimethod
npssc new-pssessionconfigurationfile
nsn new-pssession
rsn remove-pssession
rsnp remove-pssnapin
rujb resume-job
rwmi remove-wmiobject
sc set-content
shcm show-command
sujb suspend-job
swmi set-wmiinstance
trcm trace-command
wget invoke-webrequest
";

fn pairs(text: &'static str) -> impl Iterator<Item = (&'static str, &'static str)> {
    text.lines().filter_map(|line| line.split_once(' '))
}

/// The command behind an alias that PowerShell itself has.
pub fn alias(name: &str, old: bool) -> Option<&'static str> {
    static ALL: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| pairs(ALIASES).collect());
    static OLD: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| pairs(OLD_ALIASES).collect());
    ALL.get(name)
        .or_else(|| OLD.get(name).filter(|_| old))
        .copied()
}

/// Commands that only show or calculate something.
const HARMLESS: &str = "
add-member clear-host compare-object convert-path convertfrom-csv convertfrom-json
convertfrom-markdown convertfrom-securestring convertfrom-stringdata convertto-csv convertto-html
convertto-json convertto-securestring convertto-xml find-module find-package find-script
foreach-object format-custom format-hex format-list format-table format-wide get-acl get-alias
get-appxpackage get-authenticodesignature get-bitlockervolume get-childitem get-cimclass
get-ciminstance get-clipboard get-command get-computerinfo get-content get-counter get-credential
get-culture get-date get-disk get-dnsclientcache get-dnsclientserveraddress get-error get-event
get-eventlog get-executionpolicy get-filehash get-formatdata get-help get-history get-host
get-hotfix get-installedmodule get-item get-itemproperty get-itempropertyvalue get-job
get-localgroup get-localgroupmember get-localuser get-location get-member get-module
get-mpcomputerstatus get-mppreference get-netadapter get-netadapterstatistics
get-netconnectionprofile get-netfirewallprofile get-netfirewallrule get-netipaddress
get-netipconfiguration get-netipinterface get-netneighbor get-netroute get-nettcpconnection
get-netudpendpoint get-package get-packageprovider get-packagesource get-partition
get-physicaldisk get-pnpdevice get-printer get-printjob get-process get-psdrive get-psprovider
get-psreadlinekeyhandler get-psreadlineoption get-psrepository get-random get-runspace
get-scheduledtask get-scheduledtaskinfo get-service get-smbshare get-timezone get-uiculture
get-unique get-uptime get-variable get-verb get-volume get-windowsoptionalfeature get-winevent
get-wmiobject group-object import-clixml import-csv join-path join-string measure-command
measure-object new-guid new-temporaryfile new-timespan out-default out-gridview out-host out-null
out-string read-host receive-job resolve-dnsname resolve-path select-object select-string
select-xml set-clipboard set-strictmode show-markdown sort-object split-path start-sleep
test-connection test-json test-modulemanifest test-netconnection test-path wait-event wait-job
wait-process where-object write-debug write-error write-host write-information write-output
write-progress write-verbose write-warning
";

/// Commands with rules of their own in `commands.rs`.
const CHECKED: &str = "
add-content clear-content clear-disk clear-item clear-itemproperty clear-variable compress-archive
copy-item expand-archive export-clixml export-csv format-volume initialize-disk invoke-command
invoke-expression invoke-item invoke-restmethod invoke-webrequest mkdir move-item new-alias
new-item new-itemproperty new-object new-variable out-file pop-location push-location
remove-item remove-itemproperty remove-partition remove-storagepool remove-variable
remove-virtualdisk rename-item reset-physicaldisk set-alias set-content set-item set-itemproperty
set-location set-variable start-job start-process start-threadjob start-transcript stop-process
stop-transcript tee-object
";

pub fn is_harmless(name: &str) -> bool {
    HARMLESS.split_whitespace().any(|n| n == name)
}

pub fn is_known(name: &str) -> bool {
    is_harmless(name) || CHECKED.split_whitespace().any(|n| n == name)
}

/// Does it look like `Verb-Noun`?
pub fn is_command_name(name: &str) -> bool {
    name.split_once('-').is_some_and(|(verb, noun)| {
        verb.len() > 1
            && verb.chars().all(char::is_alphabetic)
            && noun.starts_with(char::is_alphabetic)
            && noun
                .chars()
                .all(|c| c.is_alphanumeric() || "_-".contains(c))
    })
}

#[derive(Debug)]
pub struct Parameter {
    pub name: String,
    pub aliases: Vec<String>,
    pub takes_value: bool,
    pub position: Option<usize>,
}

const COMMON: &str =
    "Verbose/vb Debug/db ErrorAction/ea= WarningAction/wa= InformationAction/infa= \
    ProgressAction/proga= ErrorVariable/ev= WarningVariable/wv= InformationVariable/iv= \
    OutVariable/ov= OutBuffer/ob= PipelineVariable/pv= WhatIf/wi Confirm/cf";

fn read_parameters(text: &str) -> Vec<Parameter> {
    text.split_whitespace()
        .map(|word| {
            let word = word.to_lowercase();
            let (names, position) = word.split_once('=').unwrap_or((&word, ""));
            let mut names = names.split('/').map(str::to_owned);
            Parameter {
                name: names.next().unwrap_or_default(),
                aliases: names.collect(),
                takes_value: word.contains('='),
                position: position.parse().ok(),
            }
        })
        .collect()
}

/// The parameters of a command, as PowerShell itself lists them. Commands that
/// are not in the list have only the common ones.
pub fn parameters(command: &str) -> Option<&'static [Parameter]> {
    ALL_PARAMETERS.get(command).map(Vec::as_slice)
}

pub fn commands_with_parameters() -> Vec<&'static str> {
    ALL_PARAMETERS.keys().map(String::as_str).collect()
}

static ALL_PARAMETERS: LazyLock<HashMap<String, Vec<Parameter>>> = LazyLock::new(|| {
    include_str!("parameters.txt")
        .lines()
        .filter_map(|line| line.split_once(' '))
        .map(|(name, rest)| {
            let mut list = read_parameters(rest);
            list.extend(read_parameters(COMMON));
            (name.to_lowercase(), list)
        })
        .collect()
});

/// Classes whose values can be created and converted without any effect.
const TYPES: &str = "
array bigint bool boolean byte byte[] char char[] collections.arraylist
collections.generic.dictionary collections.generic.hashset collections.generic.list
collections.generic.queue collections.generic.stack collections.hashtable
collections.specialized.ordereddictionary culture cultureinfo datetime datetimeoffset decimal
double float globalization.cultureinfo guid hashtable int int[] int16 int32 int64 io.stringreader
io.stringwriter ipaddress long mailaddress math net.ipaddress net.mail.mailaddress net.webclient
nullable numerics.biginteger object object[] ordered pscustomobject psobject random regex sbyte
securestring short single string string[] text.stringbuilder timespan uint uint16 uint32 uint64
ulong uri ushort version void xml xmldocument diagnostics.stopwatch
management.automation.psobject management.automation.pscustomobject
";

/// Classes for files. Creating one does not touch the file.
const FILE_TYPES: &str = "io.fileinfo io.directoryinfo";

/// Static members that only read or calculate. `*` means all of them.
const MEMBERS: &str = "
array:* bitconverter:* bool:* boolean:* byte:* char:* convert:* datetime:* datetimeoffset:*
decimal:* double:* enum:getnames,getvalues,parse,isdefined float:* guid:* int:* int16:* int32:*
int64:* long:* math:* regex:* single:* string:* stringcomparer:* timespan:* timezoneinfo:*
uint32:* uint64:* uri:* version:* io.path:* text.encoding:* linq.enumerable:*
globalization.cultureinfo:* cultureinfo:* net.ipaddress:* ipaddress:* numerics.biginteger:*
bigint:* diagnostics.stopwatch:* runtime.interopservices.runtimeinformation:*
net.dns:gethostaddresses,gethostentry,gethostname,getaddressinfo
environment:getenvironmentvariable,getenvironmentvariables,getfolderpath,getlogicaldrives,machinename,newline,osversion,processorcount,tickcount,tickcount64,username,userdomainname,version,currentdirectory,systemdirectory,is64bitoperatingsystem,is64bitprocess
console:write,writeline,readline,readkey,beep,outputencoding,inputencoding,windowwidth,windowheight,foregroundcolor,backgroundcolor,out,error,in
io.file:exists,readalltext,readalllines,readallbytes,readlines,getlastwritetime,getlastwritetimeutc,getcreationtime,getcreationtimeutc,getlastaccesstime,getattributes
io.directory:exists,getfiles,getdirectories,getfilesystementries,enumeratefiles,enumeratedirectories,enumeratefilesystementries,getcurrentdirectory,getparent,getlastwritetime,getcreationtime,getlogicaldrives,getdirectoryroot
io.driveinfo:getdrives
diagnostics.process:getprocesses,getprocessbyid,getprocessesbyname,getcurrentprocess
security.principal.windowsidentity:getcurrent
consolecolor:* dayofweek:* io.searchoption:* stringcomparison:* stringsplitoptions:*
text.regularexpressions.regexoptions:* text.regularexpressions.regex:* environment+specialfolder:*
";

pub fn type_name(name: &str) -> String {
    let name = name.to_lowercase();
    let name = name.strip_prefix("system.").unwrap_or(&name);
    name.split('[')
        .next()
        .filter(|generic| generic.starts_with("collections.generic."))
        .unwrap_or(name)
        .split('`')
        .next()
        .unwrap_or_default()
        .to_owned()
}

pub fn is_file_type(name: &str) -> bool {
    FILE_TYPES.split_whitespace().any(|n| n == name)
}

pub fn is_safe_type(name: &str) -> bool {
    is_file_type(name) || TYPES.split_whitespace().any(|n| n == name)
}

pub fn is_safe_static(class: &str, member: &str) -> bool {
    MEMBERS
        .split_whitespace()
        .filter_map(|entry| entry.split_once(':'))
        .any(|(name, members)| {
            name == class && (members == "*" || members.split(',').any(|m| m == member))
        })
}

/// Methods of values that change nothing outside the command.
const METHODS: &str = "
add adddays addhours addmilliseconds addminutes addmonths addrange addseconds addticks addyears
append appendformat appendline clone compareto contains containskey containsvalue endswith equals
getbytes getchars getdirectories getenumerator getfiles getfilesystem getfilesysteminfos
gethashcode getlength getstring gettype getupperbound getvalue indexof indexofany insert ismatch
item lastindexof match matches normalize padleft padright pop push peek enqueue dequeue replace
reverse sort split startswith substring subtract toarray tobase64string tochararray tofiletime
tolocaltime tolongdatestring tolongtimestring tolower tolowerinvariant toshortdatestring
toshorttimestring tostring touniversaltime toupper toupperinvariant trim trimend trimstart
trygetvalue
";

pub fn is_safe_method(name: &str) -> bool {
    METHODS.split_whitespace().any(|n| n == name)
}

/// Attributes of parameters and functions.
pub fn is_known_attribute(name: &str) -> bool {
    let name = name.to_lowercase();
    let name = name.rsplit('.').next().unwrap_or(&name);
    name.starts_with("validate")
        || name.starts_with("allow")
        || matches!(name, "parameter" | "cmdletbinding" | "alias" | "outputtype")
}

/// Environment variables that decide which program runs, or what it loads.
pub fn is_vital_variable(name: &str) -> bool {
    let name = name.to_lowercase();
    matches!(
        name.as_str(),
        "path"
            | "pathext"
            | "psmodulepath"
            | "comspec"
            | "systemroot"
            | "windir"
            | "systemdrive"
            | "userprofile"
            | "homedrive"
            | "homepath"
            | "home"
            | "node_options"
            | "pythonstartup"
            | "pythonpath"
            | "perl5opt"
            | "rubyopt"
            | "editor"
            | "visual"
            | "pager"
            | "rustc_wrapper"
            | "java_tool_options"
            | "__psexecutionpolicypreference"
            | "psexecutionpolicypreference"
    ) || name.starts_with("git_")
        || name.starts_with("dotnet_startup")
        || name.starts_with("cor_")
        || name.starts_with("coreclr_")
}
