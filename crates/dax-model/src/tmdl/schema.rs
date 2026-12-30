//! The parent determines whether a keyword introduces an object or a property.
//! For example, `column` names an object under a table and a reference under a level.

use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Named,
    Single,
    Repeated,
    Property,
    Unknown,
}

pub(super) fn kind(parent: &str, key: &str, named: bool) -> Kind {
    use Kind::*;
    match (parent, key) {
        ("model", "culture") if !named => Property,
        (
            "model",
            "table"
            | "relationship"
            | "role"
            | "function"
            | "culture"
            | "cultureinfo"
            | "perspective"
            | "expression"
            | "querygroup"
            | "bindinginfo"
            | "datasource"
            | "analyticsaimetadata"
            | "package",
        )
        | ("table", "column" | "measure" | "hierarchy" | "calendar" | "partition" | "set")
        | ("column", "variation")
        | ("hierarchy", "level")
        | ("calculationgroup", "calculationitem")
        | ("role", "tablepermission" | "member")
        | ("tablepermission", "columnpermission")
        | ("perspective", "perspectivetable")
        | (
            "perspectivetable",
            "perspectivemeasure" | "perspectivehierarchy" | "perspectivecolumn",
        )
        | (_, "annotation" | "extendedproperty") => Named,

        ("model", "dataaccessoptions" | "automaticaggregationoptions")
        | ("table", "calculationgroup" | "defaultdetailrowsdefinition" | "refreshpolicy")
        | ("measure", "kpi" | "detailrowsdefinition" | "formatstringdefinition")
        | ("column", "alternateof" | "relatedcolumndetails")
        | ("calculationgroup", "noselectionexpression" | "multipleoremptyselectionexpression")
        | (
            "calculationitem" | "noselectionexpression" | "multipleoremptyselectionexpression",
            "formatstringdefinition",
        )
        | ("partition", "source" | "datacoveragedefinition")
        | ("cultureinfo" | "culture", "translations" | "linguisticmetadata")
        | ("datasource", "connectiondetails" | "credential") => Single,

        ("calendar", "calendarcolumngroup")
        | ("calendarcolumngroup", "associatedcolumn" | "column")
        | ("relatedcolumndetails", "groupbycolumn")
        | (_, "changedproperty" | "excludedartifact") => Repeated,

        (
            "database",
            "compatibilitylevel" | "compatibilitymode" | "storagelocation" | "description" | "id"
            | "language",
        )
        | (
            "model",
            "storagelocation"
            | "defaultmode"
            | "defaultdataview"
            | "collation"
            | "defaultpowerbidatasourceversion"
            | "forceuniquenames"
            | "discourageimplicitmeasures"
            | "discouragereportmeasures"
            | "datasourcevariablesoverridebehavior"
            | "datasourcedefaultmaxconnections"
            | "sourcequeryculture"
            | "mattributes"
            | "discouragecompositemodels"
            | "disableautoexists"
            | "maxparallelismperrefresh"
            | "maxparallelismperquery"
            | "directlakebehavior"
            | "valuefilterbehavior"
            | "selectionexpressionbehavior"
            | "metadataaccesspolicy"
            | "defaultdirectlakeindexingbehavior"
            | "defaultmeasure",
        )
        | ("dataaccessoptions", "fastcombine" | "legacyredirects" | "returnerrorvaluesasnull")
        | (
            "automaticaggregationoptions",
            "querycoverage"
            | "detailtableminrows"
            | "aggregationtablemaxrows"
            | "aggregationtablesizelimit",
        )
        | (
            "table",
            "showasvariationsonly"
            | "isprivate"
            | "alternatesourceprecedence"
            | "excludefrommodelrefresh"
            | "systemmanaged"
            | "excludefromautomaticaggregations"
            | "directlakeindexingbehavior",
        )
        | ("table" | "column" | "measure", "datacategory")
        | ("table" | "column" | "measure" | "hierarchy" | "function", "ishidden")
        | ("measure" | "column" | "hierarchy", "displayfolder")
        | ("measure" | "column", "datatype" | "formatstring")
        | ("measure", "issimplemeasure")
        | (
            "column",
            "sourcecolumn"
            | "columnorigin"
            | "sortbycolumn"
            | "isunique"
            | "iskey"
            | "isnullable"
            | "alignment"
            | "tabledetailposition"
            | "isdefaultlabel"
            | "isdefaultimage"
            | "summarizeby"
            | "isavailableinmdx"
            | "keepuniquerows"
            | "displayordinal"
            | "sourceprovidertype"
            | "encodinghint"
            | "stringindexingbehavior"
            | "fulltextindexingbehavior"
            | "isdatatypeinferred"
            | "isnameinferred"
            | "expressioncontext"
            | "type",
        )
        | ("variation", "isdefault" | "relationship" | "defaulthierarchy" | "defaultcolumn")
        | ("alternateof", "basecolumn" | "basetable" | "summarization")
        | ("set", "isdynamic" | "ishidden" | "displayfolder")
        | ("hierarchy", "hidemembers")
        | ("level", "column" | "ordinal")
        | ("calendarcolumngroup", "primarycolumn" | "timeunit")
        | (
            "kpi",
            "targetdescription" | "targetexpression" | "targetformatstring" | "statusgraphic"
            | "statusdescription" | "statusexpression" | "trendgraphic" | "trenddescription"
            | "trendexpression",
        )
        | ("calculationgroup", "precedence")
        | ("calculationitem", "ordinal")
        | (
            "partition",
            "mode" | "dataview" | "querygroup" | "sourcetype" | "retaindatatillforcecalculate",
        )
        | (
            "source",
            "entityname"
            | "schemaname"
            | "expressionsource"
            | "query"
            | "datasource"
            | "retaindatatillforcecalculate"
            | "start"
            | "end"
            | "granularity"
            | "refreshbookmark",
        )
        | (
            "refreshpolicy",
            "mode"
            | "policytype"
            | "rollingwindowgranularity"
            | "rollingwindowperiods"
            | "incrementalgranularity"
            | "incrementalperiods"
            | "incrementalperiodsoffset"
            | "pollingexpression"
            | "sourceexpression",
        )
        | (
            "relationship",
            "isactive"
            | "fromcolumn"
            | "tocolumn"
            | "fromcardinality"
            | "tocardinality"
            | "crossfilteringbehavior"
            | "securityfilteringbehavior"
            | "joinondatebehavior"
            | "relyonreferentialintegrity",
        )
        | ("role", "modelpermission")
        | ("tablepermission" | "columnpermission", "metadatapermission")
        | ("member", "membertype" | "memberid" | "identityprovider")
        | ("perspectivetable", "includeall")
        | ("linguisticmetadata", "contenttype")
        | (
            "expression",
            "kind"
            | "mattributes"
            | "querygroup"
            | "parametervaluescolumn"
            | "expressionsource"
            | "remoteparametername",
        )
        | ("bindinginfo", "type" | "connectionid")
        | (
            "datasource",
            "type" | "connectionstring" | "impersonationmode" | "account" | "password" | "provider"
            | "isolation" | "timeout" | "maxconnections" | "contextexpression" | "options",
        )
        | ("extendedproperty", "type")
        | (_, "description" | "lineagetag" | "sourcelineagetag") => Property,
        _ if default_property(parent) == Some(key) && parent != "column" => Property,
        _ => Unknown,
    }
}

/// `measure M = 1` and `measure M` with a child `expression = 1` set the same property.
pub(super) fn default_property(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "measure"
        | "column"
        | "function"
        | "expression"
        | "calculationitem"
        | "formatstringdefinition"
        | "detailrowsdefinition"
        | "defaultdetailrowsdefinition"
        | "noselectionexpression"
        | "multipleoremptyselectionexpression"
        | "source"
        | "datacoveragedefinition" => "expression",
        "tablepermission" => "filterexpression",
        "columnpermission" => "metadatapermission",
        "partition" => "sourcetype",
        "datasource" => "type",
        "member" => "membertype",
        "calendarcolumngroup" => "timeunit",
        "associatedcolumn" | "groupbycolumn" | "changedproperty" | "excludedartifact" => "value",
        "annotation" | "extendedproperty" | "linguisticmetadata" | "credential" | "set" => "value",
        _ => return None,
    })
}

pub(super) fn flag(key: &str) -> bool {
    key.starts_with("is") && key != "isolation"
        || matches!(
            key,
            "showasvariationsonly"
                | "systemmanaged"
                | "keepuniquerows"
                | "includeall"
                | "excludefrommodelrefresh"
                | "excludefromautomaticaggregations"
                | "relyonreferentialintegrity"
                | "retaindatatillforcecalculate"
                | "fastcombine"
                | "legacyredirects"
                | "returnerrorvaluesasnull"
                | "forceuniquenames"
                | "discourageimplicitmeasures"
                | "discouragereportmeasures"
                | "discouragecompositemodels"
        )
}

// TOM accepts the enum name (case insensitive) or its numeric representation.
pub(super) trait Decode: Sized {
    fn decode(s: &str) -> Option<Self>;
}

macro_rules! values {
    ($ty:ident: $($variant:ident = $number:literal),+) => {
        impl TryFrom<i64> for $ty {
            type Error = i64;

            fn try_from(value: i64) -> Result<Self, i64> {
                match value {
                    $($number => Ok(Self::$variant),)+
                    _ => Err(value),
                }
            }
        }

        impl Decode for $ty {
            fn decode(s: &str) -> Option<Self> {
                $(if s.eq_ignore_ascii_case(stringify!($variant)) || s == stringify!($number) {
                    return Some(Self::$variant);
                })+
                None
            }
        }
    };
}

values!(DataType: String=2, Int64=6, Double=8, DateTime=9, Decimal=10, Boolean=11, Binary=17, Variant=20);
values!(Mode: Import=0, DirectQuery=1, Default=2, Push=3, Dual=4, DirectLake=5);
values!(PartitionKind: Query=1, Calculated=2, None=3, M=4, Entity=5, PolicyRange=6, Inferred=8, Parquet=9);
values!(Cardinality: None=0, One=1, Many=2);
values!(CrossFiltering: OneDirection=1, BothDirections=2, Automatic=3);
values!(SecurityFiltering: OneDirection=1, BothDirections=2, None=3);
values!(ModelPermission: None=1, Read=2, ReadRefresh=3, Refresh=4, Administrator=5);
values!(MetadataPermission: Default=0, None=1, Read=2);

// Preview compares these settings by name even if TMDL used the TOM number.
pub(super) fn setting_name(key: &str, text: &str) -> Option<&'static str> {
    let (first, names): (usize, &[&str]) = match key {
        "expressioncontext" => (1, &["standard", "usercontext"]),
        "selectionexpressionbehavior" => (0, &["automatic", "visual", "nonvisual"]),
        "valuefilterbehavior" => (0, &["automatic", "independent", "coalesced"]),
        "summarization" => (0, &["groupby", "sum", "count", "min", "max"]),
        _ => return None,
    };
    if let Ok(n) = text.parse::<usize>() {
        return names.get(n.checked_sub(first)?).copied();
    }
    names.iter().copied().find(|n| text.eq_ignore_ascii_case(n))
}

pub(super) fn valid(parent: &str, key: &str, text: &str) -> bool {
    let one_of = |words: &str| {
        words
            .split_ascii_whitespace()
            .any(|w| text.eq_ignore_ascii_case(w))
    };
    match key {
        _ if flag(key) => one_of("true false"),
        "datatype" => DataType::decode(text).is_some() || one_of("unknown automatic 1 19"),
        "sourcetype" => PartitionKind::decode(text).is_some() || one_of("calculationGroup 7"),
        "mode" if parent == "refreshpolicy" => one_of("import hybrid 0 1"),
        "mode" | "defaultmode" => Mode::decode(text).is_some(),
        "fromcardinality" | "tocardinality" => Cardinality::decode(text).is_some(),
        "crossfilteringbehavior" => CrossFiltering::decode(text).is_some(),
        "securityfilteringbehavior" => SecurityFiltering::decode(text).is_some(),
        "joinondatebehavior" => one_of("dateAndTime datePartOnly 1 2"),
        "modelpermission" => ModelPermission::decode(text).is_some(),
        "metadatapermission" => MetadataPermission::decode(text).is_some(),
        "compatibilitylevel"
        | "precedence"
        | "ordinal"
        | "displayordinal"
        | "tabledetailposition"
        | "alternatesourceprecedence"
        | "maxparallelismperquery"
        | "maxparallelismperrefresh"
        | "disableautoexists"
        | "datasourcedefaultmaxconnections"
        | "rollingwindowperiods"
        | "incrementalperiods"
        | "incrementalperiodsoffset"
        | "maxconnections" => text.parse::<i32>().is_ok(),
        "expressioncontext"
        | "selectionexpressionbehavior"
        | "valuefilterbehavior"
        | "summarization" => setting_name(key, text).is_some(),
        "summarizeby" => {
            one_of("default none sum min max count average distinctCount 1 2 3 4 5 6 7 8")
        }
        "encodinghint" => one_of("default hash value 0 1 2"),
        "alignment" => one_of("default left right center 1 2 3 4"),
        "stringindexingbehavior" | "fulltextindexingbehavior" => {
            one_of("off auto explicit full 0 1 2 3")
        }
        "directlakeindexingbehavior" | "defaultdirectlakeindexingbehavior" => {
            one_of("auto explicit full default 0 1 2 3")
        }
        "directlakebehavior" => one_of("automatic directLakeOnly directQueryOnly 0 1 2"),
        "hidemembers" => one_of("default hideBlankMembers 0 1"),
        "contenttype" => one_of("xml json 0 1"),
        "defaultdataview" | "dataview" => one_of("full sample default 0 1 3"),
        "defaultpowerbidatasourceversion" => one_of("powerBI_V1 powerBI_V2 powerBI_V3 0 1 2"),
        "rollingwindowgranularity" | "incrementalgranularity" => {
            one_of("day month quarter year 0 1 2 3")
        }
        "policytype" => one_of("basic 0"),
        "metadataaccesspolicy" => one_of("inherited basic calculationDefinitions 0 1 2"),
        "datasourcevariablesoverridebehavior" => one_of("disallow allow 0 1"),
        "type" if parent == "datasource" => one_of("provider structured 1 2"),
        "type" if parent == "column" => {
            one_of("data calculated rowNumber calculatedTableColumn 1 2 3 4")
        }
        "type" if parent == "extendedproperty" => one_of("string json 0 1"),
        "membertype" => one_of("activeDirectory external auto user group 1 2 3"),
        _ => true,
    }
}
