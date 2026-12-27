<?php
// PHP's own classes, written by scripts/php-classes.mjs from php-src's stubs.
namespace {
class AddressInfo {}
class AllowDynamicProperties {}
class AppendIterator extends IteratorIterator {function append(); function rewind(); function valid(); function current(); function next(); function getIteratorIndex(); function getArrayIterator();}
class ArgumentCountError extends TypeError {}
class ArithmeticError extends Error {}
interface ArrayAccess {function offsetExists(); function offsetGet(); function offsetSet(); function offsetUnset();}
class ArrayIterator implements SeekableIterator, ArrayAccess, Serializable, Countable {function offsetExists(); function offsetGet(); function offsetSet(); function offsetUnset(); function append(); function getArrayCopy(); function count(); function getFlags(); function setFlags(); function asort(); function ksort(); function uasort(); function uksort(); function natsort(); function natcasesort(); function unserialize(); function serialize(); function rewind(); function current(); function key(); function next(); function valid(); function seek();}
class ArrayObject implements IteratorAggregate, ArrayAccess, Serializable, Countable {function offsetExists(); function offsetGet(); function offsetSet(); function offsetUnset(); function append(); function getArrayCopy(); function count(); function getFlags(); function setFlags(); function asort(); function ksort(); function uasort(); function uksort(); function natsort(); function natcasesort(); function unserialize(); function serialize(); function getIterator(); function exchangeArray(); function setIteratorClass(); function getIteratorClass();}
class AssertionError extends Error {}
class Attribute {}
interface BackedEnum extends UnitEnum {function from(); function tryFrom();}
class BadFunctionCallException extends LogicException {}
class BadMethodCallException extends BadFunctionCallException {}
class COMPersistHelper {}
class CURLFile {function getFilename(); function getMimeType(); function getPostFilename(); function setMimeType(); function setPostFilename();}
class CURLStringFile {}
class CachingIterator extends IteratorIterator implements ArrayAccess, Countable, Stringable {function rewind(); function valid(); function next(); function hasNext(); function getFlags(); function setFlags(); function offsetGet(); function offsetSet(); function offsetUnset(); function offsetExists(); function getCache(); function count();}
class CallbackFilterIterator extends FilterIterator {function accept();}
class ClosedGeneratorException extends Exception {}
class Closure {}
class Collator {function create(); function compare(); function sort(); function sortWithSortKeys(); function asort(); function getAttribute(); function setAttribute(); function getStrength(); function setStrength(); function getLocale(); function getErrorCode(); function getErrorMessage(); function getSortKey();}
class CompileError extends Error {}
interface Countable {function count();}
class CurlHandle {}
class CurlMultiHandle {}
class CurlShareHandle {}
class CurlSharePersistentHandle {}
class DOMAttr extends DOMNode {function isId();}
class DOMCdataSection extends DOMText {}
class DOMCharacterData extends DOMNode implements DOMChildNode {function appendData(); function substringData(); function insertData(); function deleteData(); function replaceData(); function replaceWith(); function remove(); function before(); function after();}
interface DOMChildNode {function remove(); function before(); function after(); function replaceWith();}
class DOMComment extends DOMCharacterData {}
class DOMDocument extends DOMNode implements DOMParentNode {function createAttribute(); function createAttributeNS(); function createCDATASection(); function createComment(); function createDocumentFragment(); function createElement(); function createElementNS(); function createEntityReference(); function createProcessingInstruction(); function createTextNode(); function getElementById(); function getElementsByTagName(); function getElementsByTagNameNS(); function importNode(); function load(); function loadXML(); function normalizeDocument(); function registerNodeClass(); function save(); function loadHTML(); function loadHTMLFile(); function saveHTML(); function saveHTMLFile(); function saveXML(); function schemaValidate(); function schemaValidateSource(); function relaxNGValidate(); function relaxNGValidateSource(); function validate(); function xinclude(); function adoptNode(); function append(); function prepend(); function replaceChildren();}
class DOMDocumentFragment extends DOMNode implements DOMParentNode {function appendXML(); function append(); function prepend(); function replaceChildren();}
class DOMDocumentType extends DOMNode {}
class DOMElement extends DOMNode implements \DOMParentNode, \DOMChildNode {function getAttribute(); function getAttributeNames(); function getAttributeNS(); function getAttributeNode(); function getAttributeNodeNS(); function getElementsByTagName(); function getElementsByTagNameNS(); function hasAttribute(); function hasAttributeNS(); function removeAttribute(); function removeAttributeNS(); function removeAttributeNode(); function setAttribute(); function setAttributeNS(); function setAttributeNode(); function setAttributeNodeNS(); function setIdAttribute(); function setIdAttributeNS(); function setIdAttributeNode(); function toggleAttribute(); function remove(); function before(); function after(); function replaceWith(); function append(); function prepend(); function replaceChildren(); function insertAdjacentElement(); function insertAdjacentText();}
class DOMEntity extends DOMNode {}
class DOMEntityReference extends DOMNode {}
class DOMException extends Exception {}
class DOMImplementation {function hasFeature(); function createDocumentType(); function createDocument();}
class DOMNameSpaceNode {}
class DOMNamedNodeMap implements IteratorAggregate, Countable {function getNamedItem(); function getNamedItemNS(); function item(); function count(); function getIterator();}
class DOMNode {function appendChild(); function C14N(); function C14NFile(); function cloneNode(); function getLineNo(); function getNodePath(); function hasAttributes(); function hasChildNodes(); function insertBefore(); function isDefaultNamespace(); function isSameNode(); function isEqualNode(); function isSupported(); function lookupNamespaceURI(); function lookupPrefix(); function normalize(); function removeChild(); function replaceChild(); function contains(); function getRootNode(); function compareDocumentPosition();}
class DOMNodeList implements IteratorAggregate, Countable {function count(); function getIterator(); function item();}
class DOMNotation extends DOMNode {}
interface DOMParentNode {function append(); function prepend(); function replaceChildren();}
class DOMProcessingInstruction extends DOMNode {}
class DOMText extends DOMCharacterData {function isWhitespaceInElementContent(); function isElementContentWhitespace(); function splitText();}
class DOMXPath {function evaluate(); function query(); function registerNamespace(); function registerPhpFunctions(); function registerPhpFunctionNS(); function quote();}
class DateError extends Error {}
class DateException extends Exception {}
class DateInterval {function createFromDateString(); function format();}
class DateInvalidOperationException extends DateException {}
class DateInvalidTimeZoneException extends DateException {}
class DateMalformedIntervalStringException extends DateException {}
class DateMalformedPeriodStringException extends DateException {}
class DateMalformedStringException extends DateException {}
class DateObjectError extends DateError {}
class DatePeriod implements IteratorAggregate {function createFromISO8601String(); function getStartDate(); function getEndDate(); function getDateInterval(); function getRecurrences(); function getIterator();}
class DateRangeError extends DateError {}
class DateTime implements DateTimeInterface {function createFromImmutable(); function createFromInterface(); function createFromFormat(); function createFromTimestamp(); function getLastErrors(); function format(); function modify(); function add(); function sub(); function getTimezone(); function setTimezone(); function getOffset(); function getMicrosecond(); function setTime(); function setDate(); function setISODate(); function setTimestamp(); function setMicrosecond(); function getTimestamp(); function diff();}
class DateTimeImmutable implements DateTimeInterface {function createFromFormat(); function createFromTimestamp(); function getLastErrors(); function format(); function getTimezone(); function getOffset(); function getTimestamp(); function getMicrosecond(); function diff(); function modify(); function add(); function sub(); function setTimezone(); function setTime(); function setDate(); function setISODate(); function setTimestamp(); function setMicrosecond(); function createFromMutable(); function createFromInterface();}
interface DateTimeInterface {function format(); function getTimezone(); function getOffset(); function getTimestamp(); function getMicrosecond(); function diff();}
class DateTimeZone {function getName(); function getOffset(); function getTransitions(); function getLocation(); function listAbbreviations(); function listIdentifiers();}
class DeflateContext {}
class DelayedTargetValidation {}
class Deprecated {}
class Directory {}
class DirectoryIterator extends SplFileInfo implements SeekableIterator {function getFilename(); function getExtension(); function getBasename(); function isDot(); function rewind(); function valid(); function key(); function current(); function next(); function seek();}
class DivisionByZeroError extends ArithmeticError {}
class DomainException extends LogicException {}
class EmptyIterator implements Iterator {function current(); function next(); function key(); function valid(); function rewind();}
class EnchantBroker {}
class EnchantDictionary {}
class Error implements Throwable {}
class ErrorException extends Exception {}
class Exception implements Throwable {}
class FFI {}
class Fiber {}
class FiberError extends Error {}
class FilesystemIterator extends DirectoryIterator {function rewind(); function key(); function current(); function getFlags(); function setFlags();}
class FilterIterator extends IteratorIterator {function accept(); function rewind(); function next();}
class GMP {}
class GdFont {}
class GdImage {}
class Generator implements Iterator {}
class GlobIterator extends FilesystemIterator implements Countable {function count();}
class HashContext {}
class InfiniteIterator extends IteratorIterator {function next();}
class InflateContext {}
class InternalIterator implements Iterator {}
class IntlBreakIterator implements IteratorAggregate {function createCharacterInstance(); function createCodePointInstance(); function createLineInstance(); function createSentenceInstance(); function createTitleInstance(); function createWordInstance(); function current(); function first(); function following(); function getErrorCode(); function getErrorMessage(); function getLocale(); function getPartsIterator(); function getText(); function isBoundary(); function last(); function next(); function preceding(); function previous(); function setText(); function getIterator();}
class IntlCalendar {function createInstance(); function equals(); function fieldDifference(); function add(); function after(); function before(); function clear(); function fromDateTime(); function get(); function getActualMaximum(); function getActualMinimum(); function getAvailableLocales(); function getDayOfWeekType(); function getErrorCode(); function getErrorMessage(); function getFirstDayOfWeek(); function getGreatestMinimum(); function getKeywordValuesForLocale(); function getLeastMaximum(); function getLocale(); function getMaximum(); function getMinimalDaysInFirstWeek(); function setMinimalDaysInFirstWeek(); function getMinimum(); function getNow(); function getRepeatedWallTimeOption(); function getSkippedWallTimeOption(); function getTime(); function getTimeZone(); function getType(); function getWeekendTransition(); function inDaylightTime(); function isEquivalentTo(); function isLenient(); function isWeekend(); function roll(); function isSet(); function set(); function setDate(); function setDateTime(); function setFirstDayOfWeek(); function setLenient(); function setRepeatedWallTimeOption(); function setSkippedWallTimeOption(); function setTime(); function setTimeZone(); function toDateTime();}
class IntlChar {function hasBinaryProperty(); function charAge(); function charDigitValue(); function charDirection(); function charFromName(); function charMirror(); function charName(); function charType(); function chr(); function digit(); function enumCharNames(); function enumCharTypes(); function foldCase(); function forDigit(); function getBidiPairedBracket(); function getBlockCode(); function getCombiningClass(); function getFC_NFKC_Closure(); function getIntPropertyMaxValue(); function getIntPropertyMinValue(); function getIntPropertyValue(); function getNumericValue(); function getPropertyEnum(); function getPropertyName(); function getPropertyValueEnum(); function getPropertyValueName(); function getUnicodeVersion(); function isalnum(); function isalpha(); function isbase(); function isblank(); function iscntrl(); function isdefined(); function isdigit(); function isgraph(); function isIDIgnorable(); function isIDPart(); function isIDStart(); function isISOControl(); function isJavaIDPart(); function isJavaIDStart(); function isJavaSpaceChar(); function islower(); function isMirrored(); function isprint(); function ispunct(); function isspace(); function istitle(); function isUAlphabetic(); function isULowercase(); function isupper(); function isUUppercase(); function isUWhiteSpace(); function isWhitespace(); function isxdigit(); function ord(); function tolower(); function totitle(); function toupper();}
class IntlCodePointBreakIterator extends IntlBreakIterator {function getLastCodePoint();}
class IntlDateFormatter {function create(); function getDateType(); function getTimeType(); function getCalendar(); function setCalendar(); function getTimeZoneId(); function getCalendarObject(); function getTimeZone(); function setTimeZone(); function setPattern(); function getPattern(); function getLocale(); function setLenient(); function isLenient(); function format(); function formatObject(); function parse(); function parseToCalendar(); function localtime(); function getErrorCode(); function getErrorMessage();}
class IntlDatePatternGenerator {function create(); function getBestPattern(); function getSkeleton(); function getBaseSkeleton();}
class IntlException extends Exception {}
class IntlGregorianCalendar extends IntlCalendar {function createFromDate(); function createFromDateTime(); function setGregorianChange(); function getGregorianChange(); function isLeapYear();}
class IntlIterator implements Iterator {function current(); function key(); function next(); function rewind(); function valid();}
class IntlListFormatter {}
class IntlNumberRangeFormatter {}
class IntlPartsIterator extends IntlIterator {function getBreakIterator(); function getRuleStatus();}
class IntlRuleBasedBreakIterator extends IntlBreakIterator {function getBinaryRules(); function getRules(); function getRuleStatus(); function getRuleStatusVec();}
class IntlTimeZone {function countEquivalentIDs(); function createDefault(); function createEnumeration(); function createTimeZone(); function createTimeZoneIDEnumeration(); function fromDateTimeZone(); function getCanonicalID(); function getDisplayName(); function getDSTSavings(); function getEquivalentID(); function getErrorCode(); function getErrorMessage(); function getGMT(); function getIanaID(); function getID(); function getOffset(); function getRawOffset(); function getRegion(); function getTZDataVersion(); function getUnknown(); function getWindowsID(); function getIDForWindowsID(); function hasSameRules(); function toDateTimeZone(); function useDaylightTime();}
class InvalidArgumentException extends LogicException {}
interface Iterator extends Traversable {function current(); function next(); function key(); function valid(); function rewind();}
interface IteratorAggregate extends Traversable {function getIterator();}
class IteratorIterator implements OuterIterator {function getInnerIterator(); function rewind(); function valid(); function key(); function current(); function next();}
class JsonException extends Exception {}
interface JsonSerializable {function jsonSerialize();}
class LengthException extends LogicException {}
class LibXMLError {}
class LimitIterator extends IteratorIterator {function rewind(); function valid(); function next(); function seek(); function getPosition();}
class Locale {function getDefault(); function setDefault(); function getPrimaryLanguage(); function getScript(); function getRegion(); function getKeywords(); function getDisplayScript(); function getDisplayRegion(); function getDisplayName(); function getDisplayLanguage(); function getDisplayVariant(); function getDisplayKeyword(); function getDisplayKeywordValue(); function composeLocale(); function parseLocale(); function getAllVariants(); function filterMatches(); function lookup(); function canonicalize(); function acceptFromHttp(); function isRightToLeft(); function addLikelySubtags(); function minimizeSubtags();}
class LogicException extends Exception {}
class MessageFormatter {function create(); function format(); function formatMessage(); function parse(); function parseMessage(); function setPattern(); function getPattern(); function getLocale(); function getErrorCode(); function getErrorMessage();}
class MultipleIterator implements Iterator {function getFlags(); function setFlags(); function attachIterator(); function detachIterator(); function containsIterator(); function countIterators(); function rewind(); function valid(); function key(); function current(); function next();}
class NoDiscard {}
class NoRewindIterator extends IteratorIterator {function rewind(); function valid(); function key(); function current(); function next();}
class Normalizer {function normalize(); function isNormalized(); function getRawDecomposition();}
class NumberFormatter {function create(); function format(); function parse(); function formatCurrency(); function parseCurrency(); function setAttribute(); function getAttribute(); function setTextAttribute(); function getTextAttribute(); function setSymbol(); function getSymbol(); function setPattern(); function getPattern(); function getLocale(); function getErrorCode(); function getErrorMessage();}
class OpenSSLAsymmetricKey {}
class OpenSSLCertificate {}
class OpenSSLCertificateSigningRequest {}
class OutOfBoundsException extends RuntimeException {}
class OutOfRangeException extends LogicException {}
interface OuterIterator extends Iterator {function getInnerIterator();}
class OverflowException extends RuntimeException {}
class Override {}
class PDO {function connect(); function beginTransaction(); function commit(); function errorCode(); function errorInfo(); function exec(); function getAttribute(); function getAvailableDrivers(); function inTransaction(); function lastInsertId(); function prepare(); function query(); function quote(); function rollBack(); function setAttribute();}
class PDOException extends RuntimeException {}
class PDORow {}
class PDOStatement implements IteratorAggregate {function bindColumn(); function bindParam(); function bindValue(); function closeCursor(); function columnCount(); function debugDumpParams(); function errorCode(); function errorInfo(); function execute(); function fetch(); function fetchAll(); function fetchColumn(); function fetchObject(); function getAttribute(); function getColumnMeta(); function nextRowset(); function rowCount(); function setAttribute(); function setFetchMode(); function getIterator();}
class PDO_PGSql_Ext {function pgsqlCopyFromArray(); function pgsqlCopyFromFile(); function pgsqlCopyToArray(); function pgsqlCopyToFile(); function pgsqlLOBCreate(); function pgsqlLOBOpen(); function pgsqlLOBUnlink(); function pgsqlGetNotify(); function pgsqlGetPid();}
class PDO_SQLite_Ext {function sqliteCreateFunction(); function sqliteCreateAggregate(); function sqliteCreateCollation();}
class ParentIterator extends RecursiveFilterIterator {function accept();}
class ParseError extends CompileError {}
class Phar extends RecursiveDirectoryIterator implements Countable, ArrayAccess {function addEmptyDir(); function addFile(); function addFromString(); function buildFromDirectory(); function buildFromIterator(); function compressFiles(); function decompressFiles(); function compress(); function decompress(); function convertToExecutable(); function convertToData(); function copy(); function count(); function delete(); function delMetadata(); function extractTo(); function getAlias(); function getPath(); function getMetadata(); function getModified(); function getSignature(); function getStub(); function getVersion(); function hasMetadata(); function isBuffering(); function isCompressed(); function isFileFormat(); function isWritable(); function offsetExists(); function offsetGet(); function offsetSet(); function offsetUnset(); function setAlias(); function setDefaultStub(); function setMetadata(); function setSignatureAlgorithm(); function setStub(); function startBuffering(); function stopBuffering();}
class PharData extends RecursiveDirectoryIterator implements Countable, ArrayAccess {function addEmptyDir(); function addFile(); function addFromString(); function buildFromDirectory(); function buildFromIterator(); function compressFiles(); function decompressFiles(); function compress(); function decompress(); function convertToExecutable(); function convertToData(); function copy(); function count(); function delete(); function delMetadata(); function extractTo(); function getAlias(); function getPath(); function getMetadata(); function getModified(); function getSignature(); function getStub(); function getVersion(); function hasMetadata(); function isBuffering(); function isCompressed(); function isFileFormat(); function isWritable(); function offsetExists(); function offsetGet(); function offsetSet(); function offsetUnset(); function setAlias(); function setDefaultStub(); function setMetadata(); function setSignatureAlgorithm(); function setStub(); function startBuffering(); function stopBuffering();}
class PharException extends Exception {}
class PharFileInfo extends SplFileInfo {function chmod(); function compress(); function decompress(); function delMetadata(); function getCompressedSize(); function getCRC32(); function getContent(); function getMetadata(); function getPharFlags(); function hasMetadata(); function isCompressed(); function isCRCChecked(); function setMetadata();}
class PhpToken implements Stringable {function tokenize(); function is(); function isIgnorable(); function getTokenName();}
class PropertyHookType {}
class RangeException extends RuntimeException {}
class RecursiveArrayIterator extends ArrayIterator implements RecursiveIterator {function hasChildren(); function getChildren();}
class RecursiveCachingIterator extends CachingIterator implements RecursiveIterator {function hasChildren(); function getChildren();}
class RecursiveCallbackFilterIterator extends CallbackFilterIterator implements RecursiveIterator {function hasChildren(); function getChildren();}
class RecursiveDirectoryIterator extends FilesystemIterator implements RecursiveIterator {function hasChildren(); function getChildren(); function getSubPath(); function getSubPathname();}
class RecursiveFilterIterator extends FilterIterator implements RecursiveIterator {function hasChildren(); function getChildren();}
interface RecursiveIterator extends Iterator {function hasChildren(); function getChildren();}
class RecursiveIteratorIterator implements OuterIterator {function rewind(); function valid(); function key(); function current(); function next(); function getDepth(); function getSubIterator(); function getInnerIterator(); function beginIteration(); function endIteration(); function callHasChildren(); function callGetChildren(); function beginChildren(); function endChildren(); function nextElement(); function setMaxDepth(); function getMaxDepth();}
class RecursiveRegexIterator extends RegexIterator implements RecursiveIterator {function accept(); function hasChildren(); function getChildren();}
class RecursiveTreeIterator extends RecursiveIteratorIterator {function key(); function current(); function getPrefix(); function setPostfix(); function setPrefixPart(); function getEntry(); function getPostfix();}
class Reflection {function getModifierNames();}
class ReflectionAttribute implements Reflector {function getName(); function inNamespace(); function getNamespaceName(); function getShortName(); function getTarget(); function isRepeated(); function getArguments(); function newInstance();}
class ReflectionClass implements Reflector {function getName(); function isInternal(); function isUserDefined(); function isAnonymous(); function isInstantiable(); function isCloneable(); function getFileName(); function getStartLine(); function getEndLine(); function getDocComment(); function getConstructor(); function hasMethod(); function getMethod(); function getMethods(); function hasProperty(); function getProperty(); function getProperties(); function hasConstant(); function getConstants(); function getReflectionConstants(); function getConstant(); function getReflectionConstant(); function getInterfaces(); function getInterfaceNames(); function isInterface(); function getTraits(); function getTraitNames(); function getTraitAliases(); function isTrait(); function isEnum(); function isAbstract(); function isFinal(); function isReadOnly(); function getModifiers(); function isInstance(); function newInstance(); function newInstanceWithoutConstructor(); function newInstanceArgs(); function newLazyGhost(); function newLazyProxy(); function resetAsLazyGhost(); function resetAsLazyProxy(); function initializeLazyObject(); function isUninitializedLazyObject(); function markLazyObjectAsInitialized(); function getLazyInitializer(); function getParentClass(); function isSubclassOf(); function getStaticProperties(); function getStaticPropertyValue(); function setStaticPropertyValue(); function getDefaultProperties(); function isIterable(); function isIterateable(); function implementsInterface(); function getExtension(); function getExtensionName(); function inNamespace(); function getNamespaceName(); function getShortName(); function getAttributes();}
class ReflectionClassConstant implements Reflector {function getName(); function getValue(); function isPublic(); function isPrivate(); function isProtected(); function isFinal(); function getModifiers(); function getDeclaringClass(); function getDocComment(); function getAttributes(); function isEnumCase(); function isDeprecated(); function hasType(); function getType();}
class ReflectionConstant implements Reflector {function getName(); function inNamespace(); function getNamespaceName(); function getShortName(); function getValue(); function isDeprecated(); function getFileName(); function getExtension(); function getExtensionName(); function getAttributes();}
class ReflectionEnum extends ReflectionClass {function hasCase(); function getCase(); function getCases(); function isBacked(); function getBackingType();}
class ReflectionEnumBackedCase extends ReflectionEnumUnitCase {function getBackingValue();}
class ReflectionEnumUnitCase extends ReflectionClassConstant {function getEnum(); function getValue();}
class ReflectionException extends Exception {}
class ReflectionExtension implements Reflector {function getName(); function getVersion(); function getFunctions(); function getConstants(); function getINIEntries(); function getClasses(); function getClassNames(); function getDependencies(); function info(); function isPersistent(); function isTemporary();}
class ReflectionFiber {}
class ReflectionFunction extends ReflectionFunctionAbstract {function isAnonymous(); function isDisabled(); function invoke(); function invokeArgs(); function getClosure();}
class ReflectionFunctionAbstract implements Reflector {function inNamespace(); function isClosure(); function isDeprecated(); function isInternal(); function isUserDefined(); function isGenerator(); function isVariadic(); function isStatic(); function getClosureThis(); function getClosureScopeClass(); function getClosureCalledClass(); function getClosureUsedVariables(); function getDocComment(); function getEndLine(); function getExtension(); function getExtensionName(); function getFileName(); function getName(); function getNamespaceName(); function getNumberOfParameters(); function getNumberOfRequiredParameters(); function getParameters(); function getShortName(); function getStartLine(); function getStaticVariables(); function returnsReference(); function hasReturnType(); function getReturnType(); function hasTentativeReturnType(); function getTentativeReturnType(); function getAttributes();}
class ReflectionGenerator {}
class ReflectionIntersectionType extends ReflectionType {function getTypes();}
class ReflectionMethod extends ReflectionFunctionAbstract {function createFromMethodName(); function isPublic(); function isPrivate(); function isProtected(); function isAbstract(); function isFinal(); function isConstructor(); function isDestructor(); function getClosure(); function getModifiers(); function invoke(); function invokeArgs(); function getDeclaringClass(); function getPrototype(); function hasPrototype(); function setAccessible();}
class ReflectionNamedType extends ReflectionType {function getName(); function isBuiltin();}
class ReflectionObject extends ReflectionClass {}
class ReflectionParameter implements Reflector {function getDocComment(); function getName(); function isPassedByReference(); function canBePassedByValue(); function getDeclaringFunction(); function getDeclaringClass(); function getClass(); function hasType(); function getType(); function isArray(); function isCallable(); function allowsNull(); function getPosition(); function isOptional(); function isDefaultValueAvailable(); function getDefaultValue(); function isDefaultValueConstant(); function getDefaultValueConstantName(); function isVariadic(); function isPromoted(); function getAttributes();}
class ReflectionProperty implements Reflector {function getName(); function getMangledName(); function getValue(); function setValue(); function getRawValue(); function setRawValue(); function setRawValueWithoutLazyInitialization(); function skipLazyInitialization(); function isLazy(); function isInitialized(); function isPublic(); function isPrivate(); function isProtected(); function isPrivateSet(); function isProtectedSet(); function isStatic(); function isReadOnly(); function isDefault(); function isDynamic(); function isAbstract(); function isVirtual(); function isPromoted(); function getModifiers(); function getDeclaringClass(); function getDocComment(); function setAccessible(); function getType(); function getSettableType(); function hasType(); function hasDefaultValue(); function getDefaultValue(); function getAttributes(); function hasHooks(); function getHooks(); function hasHook(); function getHook(); function isFinal(); function isReadable(); function isWritable();}
class ReflectionReference {}
class ReflectionType implements Stringable {function allowsNull();}
class ReflectionUnionType extends ReflectionType {function getTypes();}
class ReflectionZendExtension implements Reflector {function getName(); function getVersion(); function getAuthor(); function getURL(); function getCopyright();}
interface Reflector extends Stringable {}
class RegexIterator extends FilterIterator {function accept(); function getMode(); function setMode(); function getFlags(); function setFlags(); function getRegex(); function getPregFlags(); function setPregFlags();}
class RequestParseBodyException extends Exception {}
class ResourceBundle implements IteratorAggregate, Countable {function create(); function get(); function count(); function getLocales(); function getErrorCode(); function getErrorMessage(); function getIterator();}
class ReturnTypeWillChange {}
class RoundingMode {}
class RuntimeException extends Exception {}
class SNMP {function close(); function setSecurity(); function get(); function getnext(); function walk(); function set(); function getErrno(); function getError();}
class SNMPException extends RuntimeException {}
class SQLite3 {function open(); function close(); function version(); function lastInsertRowID(); function lastErrorCode(); function lastExtendedErrorCode(); function lastErrorMsg(); function changes(); function busyTimeout(); function loadExtension(); function backup(); function escapeString(); function prepare(); function exec(); function query(); function querySingle(); function createFunction(); function createAggregate(); function createCollation(); function openBlob(); function enableExceptions(); function enableExtendedResultCodes(); function setAuthorizer();}
class SQLite3Exception extends \Exception {}
class SQLite3Result {function numColumns(); function columnName(); function columnType(); function fetchArray(); function fetchAll(); function reset(); function finalize();}
class SQLite3Stmt {function bindParam(); function bindValue(); function clear(); function close(); function execute(); function getSQL(); function paramCount(); function readOnly(); function reset(); function busy(); function explain(); function setExplain();}
interface SeekableIterator extends Iterator {function seek();}
class SensitiveParameter {}
class SensitiveParameterValue {}
interface Serializable {function serialize(); function unserialize();}
class SessionHandler implements SessionHandlerInterface, SessionIdInterface {function open(); function close(); function read(); function write(); function destroy(); function gc(); function create_sid(); function validateId();}
interface SessionHandlerInterface {function open(); function close(); function read(); function write(); function destroy(); function gc();}
interface SessionIdInterface {function create_sid();}
interface SessionUpdateTimestampHandlerInterface {function validateId(); function updateTimestamp();}
class Shmop {}
class SimpleXMLElement implements Stringable, Countable, RecursiveIterator {function xpath(); function registerXPathNamespace(); function asXML(); function saveXML(); function getNamespaces(); function getDocNamespaces(); function children(); function attributes(); function addChild(); function addAttribute(); function getName(); function count(); function rewind(); function valid(); function current(); function key(); function next(); function hasChildren(); function getChildren();}
class SimpleXMLIterator extends SimpleXMLElement {}
class SoapClient {}
class SoapFault extends Exception {}
class SoapHeader {}
class SoapParam {}
class SoapServer {function fault(); function addSoapHeader(); function setPersistence(); function setClass(); function setObject(); function getFunctions(); function addFunction(); function handle();}
class SoapVar {}
class Socket {}
class SodiumCryptoXofShake128State {}
class SodiumCryptoXofShake256State {}
class SodiumCryptoXofTurboshake128State {}
class SodiumCryptoXofTurboshake256State {}
class SodiumException extends Exception {}
class SortDirection {}
class SplDoublyLinkedList implements Iterator, Countable, ArrayAccess, Serializable {function add(); function pop(); function shift(); function push(); function unshift(); function top(); function bottom(); function count(); function isEmpty(); function setIteratorMode(); function getIteratorMode(); function offsetExists(); function offsetGet(); function offsetSet(); function offsetUnset(); function rewind(); function current(); function key(); function prev(); function next(); function valid(); function unserialize(); function serialize();}
class SplFileInfo implements Stringable {function getPath(); function getFilename(); function getExtension(); function getBasename(); function getPathname(); function getPerms(); function getInode(); function getSize(); function getOwner(); function getGroup(); function getATime(); function getMTime(); function getCTime(); function getType(); function isWritable(); function isReadable(); function isExecutable(); function isFile(); function isDir(); function isLink(); function getLinkTarget(); function getRealPath(); function getFileInfo(); function getPathInfo(); function openFile(); function setFileClass(); function setInfoClass();}
class SplFileObject extends SplFileInfo implements RecursiveIterator, SeekableIterator {function rewind(); function eof(); function valid(); function fgets(); function fread(); function fgetcsv(); function fputcsv(); function setCsvControl(); function getCsvControl(); function flock(); function fflush(); function ftell(); function fseek(); function fgetc(); function fpassthru(); function fscanf(); function fwrite(); function fstat(); function ftruncate(); function current(); function key(); function next(); function setFlags(); function getFlags(); function setMaxLineLen(); function getMaxLineLen(); function hasChildren(); function getChildren(); function seek(); function getCurrentLine();}
class SplFixedArray implements IteratorAggregate, ArrayAccess, Countable, JsonSerializable {function count(); function toArray(); function fromArray(); function getSize(); function setSize(); function offsetExists(); function offsetGet(); function offsetSet(); function offsetUnset(); function getIterator(); function jsonSerialize();}
class SplHeap implements Iterator, Countable {function extract(); function insert(); function top(); function count(); function isEmpty(); function rewind(); function current(); function key(); function next(); function valid(); function recoverFromCorruption(); protected function compare(); function isCorrupted();}
class SplMaxHeap extends SplHeap {protected function compare();}
class SplMinHeap extends SplHeap {protected function compare();}
class SplObjectStorage implements Countable, SeekableIterator, Serializable, ArrayAccess {function attach(); function detach(); function contains(); function addAll(); function removeAll(); function removeAllExcept(); function getInfo(); function setInfo(); function count(); function rewind(); function valid(); function key(); function current(); function next(); function seek(); function unserialize(); function serialize(); function offsetExists(); function offsetGet(); function offsetSet(); function offsetUnset(); function getHash();}
interface SplObserver {function update();}
class SplPriorityQueue implements Iterator, Countable {function compare(); function insert(); function setExtractFlags(); function top(); function extract(); function count(); function isEmpty(); function rewind(); function current(); function key(); function next(); function valid(); function recoverFromCorruption(); function isCorrupted(); function getExtractFlags();}
class SplQueue extends SplDoublyLinkedList {function enqueue(); function dequeue();}
class SplStack extends SplDoublyLinkedList {}
interface SplSubject {function attach(); function detach(); function notify();}
class SplTempFileObject extends SplFileObject {}
class Spoofchecker {function isSuspicious(); function areConfusable(); function setAllowedLocales(); function setChecks(); function setRestrictionLevel(); function setAllowedChars(); function getSkeleton(); function getBidiSkeleton(); function areBidiConfusable();}
class StreamBucket {}
class StreamError {}
class StreamErrorCode {}
class StreamErrorMode {}
class StreamErrorStore {}
class StreamException extends Exception {function getErrors();}
class StreamPollHandle implements Io\Poll\Handle {}
interface Stringable {}
class SysvMessageQueue {}
class SysvSemaphore {}
class SysvSharedMemory {}
interface Throwable extends Stringable {function getMessage(); function getCode(); function getFile(); function getLine(); function getTrace(); function getPrevious(); function getTraceAsString();}
class Transliterator {function create(); function createFromRules(); function createInverse(); function listIDs(); function transliterate(); function getErrorCode(); function getErrorMessage();}
interface Traversable {}
class TypeError extends Error {}
class UConverter {function convert(); function fromUCallback(); function getAliases(); function getAvailable(); function getDestinationEncoding(); function getDestinationType(); function getErrorCode(); function getErrorMessage(); function getSourceEncoding(); function getSourceType(); function getStandards(); function getSubstChars(); function reasonText(); function setDestinationEncoding(); function setSourceEncoding(); function setSubstChars(); function toUCallback(); function transcode();}
class UnderflowException extends RuntimeException {}
class UnexpectedValueException extends RuntimeException {}
class UnhandledMatchError extends Error {}
interface UnitEnum {function cases();}
class ValueError extends Error {}
class WeakMap implements ArrayAccess, Countable, IteratorAggregate {}
class WeakReference {}
class XMLParser {}
class XMLReader {function close(); function getAttribute(); function getAttributeNo(); function getAttributeNs(); function getParserProperty(); function isValid(); function lookupNamespace(); function moveToAttribute(); function moveToAttributeNo(); function moveToAttributeNs(); function moveToElement(); function moveToFirstAttribute(); function moveToNextAttribute(); function read(); function next(); function open(); function fromUri(); function fromStream(); function readInnerXml(); function readOuterXml(); function readString(); function setSchema(); function setParserProperty(); function setRelaxNGSchema(); function setRelaxNGSchemaSource(); function XML(); function fromString(); function expand();}
class XMLWriter {function openUri(); function toUri(); function openMemory(); function toMemory(); function toStream(); function setIndent(); function setIndentString(); function startComment(); function endComment(); function startAttribute(); function endAttribute(); function writeAttribute(); function startAttributeNs(); function writeAttributeNs(); function startElement(); function endElement(); function fullEndElement(); function startElementNs(); function writeElement(); function writeElementNs(); function startPi(); function endPi(); function writePi(); function startCdata(); function endCdata(); function writeCdata(); function text(); function writeRaw(); function startDocument(); function endDocument(); function writeComment(); function startDtd(); function endDtd(); function writeDtd(); function startDtdElement(); function endDtdElement(); function writeDtdElement(); function startDtdAttlist(); function endDtdAttlist(); function writeDtdAttlist(); function startDtdEntity(); function endDtdEntity(); function writeDtdEntity(); function outputMemory(); function flush();}
class XSLTProcessor {function importStylesheet(); function transformToDoc(); function transformToUri(); function transformToXml(); function setParameter(); function getParameter(); function removeParameter(); function hasExsltSupport(); function registerPHPFunctions(); function registerPHPFunctionNS(); function setProfiling(); function setSecurityPrefs(); function getSecurityPrefs();}
class ZipArchive implements Countable {function open(); function openString(); function setPassword(); function close(); function closeString(); function count(); function getStatusString(); function clearError(); function addEmptyDir(); function addFromString(); function addFile(); function replaceFile(); function addGlob(); function addPattern(); function renameIndex(); function renameName(); function setArchiveComment(); function getArchiveComment(); function setArchiveFlag(); function getArchiveFlag(); function setCommentIndex(); function setCommentName(); function setMtimeIndex(); function setMtimeName(); function getCommentIndex(); function getCommentName(); function deleteIndex(); function deleteName(); function statName(); function statIndex(); function locateName(); function getNameIndex(); function unchangeArchive(); function unchangeAll(); function unchangeIndex(); function unchangeName(); function extractTo(); function getFromName(); function getFromIndex(); function getStreamIndex(); function getStreamName(); function getStream(); function setExternalAttributesName(); function setExternalAttributesIndex(); function getExternalAttributesName(); function getExternalAttributesIndex(); function setCompressionName(); function setCompressionIndex(); function setEncryptionName(); function setEncryptionIndex(); function registerProgressCallback(); function registerCancelCallback(); function isCompressionMethodSupported(); function isEncryptionMethodSupported();}
class __PHP_Incomplete_Class {}
class com extends variant {}
class com_exception extends Exception {}
class com_safearray_proxy {}
class dotnet extends variant {}
class finfo {function file(); function buffer(); function set_flags();}
class mysqli {function autocommit(); function begin_transaction(); function change_user(); function character_set_name(); function close(); function commit(); function connect(); function dump_debug_info(); function debug(); function get_charset(); function execute_query(); function get_client_info(); function get_connection_stats(); function get_server_info(); function get_warnings(); function init(); function kill(); function multi_query(); function more_results(); function next_result(); function ping(); function poll(); function prepare(); function query(); function real_connect(); function real_escape_string(); function quote_string(); function reap_async_query(); function escape_string(); function real_query(); function release_savepoint(); function rollback(); function savepoint(); function select_db(); function set_charset(); function options(); function set_opt(); function ssl_set(); function stat(); function stmt_init(); function store_result(); function thread_safe(); function use_result(); function refresh();}
class mysqli_driver {}
class mysqli_result implements IteratorAggregate {function close(); function free(); function data_seek(); function fetch_field(); function fetch_fields(); function fetch_field_direct(); function fetch_all(); function fetch_array(); function fetch_assoc(); function fetch_object(); function fetch_row(); function fetch_column(); function field_seek(); function free_result(); function getIterator();}
class mysqli_sql_exception extends RuntimeException {}
class mysqli_stmt {function attr_get(); function attr_set(); function bind_param(); function bind_result(); function close(); function data_seek(); function execute(); function fetch(); function get_warnings(); function result_metadata(); function more_results(); function next_result(); function num_rows(); function send_long_data(); function free_result(); function reset(); function prepare(); function store_result(); function get_result();}
class mysqli_warning {}
class php_user_filter {function filter(); function seek(); function onCreate(); function onClose();}
class stdClass {}
class tidy {function getOpt(); function cleanRepair(); function parseFile(); function parseString(); function repairString(); function repairFile(); function diagnose(); function getRelease(); function getConfig(); function getStatus(); function getHtmlVer(); function getOptDoc(); function isXhtml(); function isXml(); function root(); function head(); function html(); function body();}
class tidyNode {}
class variant {}
}
namespace BcMath {
class Number implements \Stringable {}
}
namespace Dba {
class Connection {}
}
namespace Dom {
class AdjacentPosition : string {}
class Attr extends Node {function isId(); function rename();}
class CDATASection extends Text {}
class CharacterData extends Node implements ChildNode {function substringData(); function appendData(); function insertData(); function deleteData(); function replaceData(); function remove(); function before(); function after(); function replaceWith();}
interface ChildNode {function remove(); function before(); function after(); function replaceWith();}
class Comment extends CharacterData {}
class Document extends Node implements ParentNode {function getElementsByTagName(); function getElementsByTagNameNS(); function getElementsByClassName(); function createElement(); function createElementNS(); function createDocumentFragment(); function createTextNode(); function createCDATASection(); function createComment(); function createProcessingInstruction(); function importNode(); function adoptNode(); function createAttribute(); function createAttributeNS(); function getElementById(); function registerNodeClass(); function schemaValidate(); function schemaValidateSource(); function relaxNgValidate(); function relaxNgValidateSource(); function append(); function prepend(); function replaceChildren(); function importLegacyNode(); function querySelector(); function querySelectorAll();}
class DocumentFragment extends Node implements ParentNode {function appendXml(); function append(); function prepend(); function replaceChildren(); function querySelector(); function querySelectorAll();}
class DocumentType extends Node implements ChildNode {function remove(); function before(); function after(); function replaceWith();}
class DtdNamedNodeMap implements \IteratorAggregate, \Countable {function item(); function getNamedItem(); function getNamedItemNS(); function count(); function getIterator();}
class Element extends Node implements ParentNode, ChildNode {function hasAttributes(); function getAttributeNames(); function getAttribute(); function getAttributeNS(); function setAttribute(); function setAttributeNS(); function removeAttribute(); function removeAttributeNS(); function toggleAttribute(); function hasAttribute(); function hasAttributeNS(); function getAttributeNode(); function getAttributeNodeNS(); function setAttributeNode(); function setAttributeNodeNS(); function removeAttributeNode(); function getElementsByTagName(); function getElementsByTagNameNS(); function getElementsByClassName(); function insertAdjacentElement(); function insertAdjacentText(); function insertAdjacentHTML(); function setIdAttribute(); function setIdAttributeNS(); function setIdAttributeNode(); function remove(); function before(); function after(); function replaceWith(); function append(); function prepend(); function replaceChildren(); function querySelector(); function querySelectorAll(); function closest(); function matches(); function getInScopeNamespaces(); function getDescendantNamespaces(); function rename();}
class Entity extends Node {}
class EntityReference extends Node {}
class HTMLCollection implements \IteratorAggregate, \Countable {function item(); function namedItem(); function count(); function getIterator();}
class HTMLDocument extends Document {}
class HTMLElement extends Element {}
class Implementation {function createDocumentType(); function createDocument(); function createHTMLDocument();}
class NamedNodeMap implements \IteratorAggregate, \Countable {function item(); function getNamedItem(); function getNamedItemNS(); function count(); function getIterator();}
class NamespaceInfo {}
class Node {function getRootNode(); function hasChildNodes(); function normalize(); function cloneNode(); function isEqualNode(); function isSameNode(); function compareDocumentPosition(); function contains(); function lookupPrefix(); function lookupNamespaceURI(); function isDefaultNamespace(); function insertBefore(); function appendChild(); function replaceChild(); function removeChild(); function getLineNo(); function getNodePath(); function C14N(); function C14NFile();}
class NodeList implements \IteratorAggregate, \Countable {function count(); function getIterator(); function item();}
class Notation extends Node {}
interface ParentNode {function append(); function prepend(); function replaceChildren(); function querySelector(); function querySelectorAll();}
class ProcessingInstruction extends CharacterData {}
class Text extends CharacterData {function splitText();}
class TokenList implements \IteratorAggregate, \Countable {}
class XMLDocument extends Document {}
class XPath {}
}
namespace FFI {
class CData {}
class CType {}
class Exception extends \Error {}
class ParserException extends Exception {}
}
namespace FTP {
class Connection {}
}
namespace Filter {
class FilterException extends \Exception {}
class FilterFailedException extends FilterException {}
}
namespace Io {
class IoException extends \Exception {}
}
namespace Io\Poll {
class Backend {}
class BackendUnavailableException extends PollException {}
class Context {}
class Event {}
class FailedContextInitializationException extends FailedPollOperationException {}
class FailedHandleAddException extends FailedPollOperationException {}
class FailedPollOperationException extends PollException {}
class FailedPollWaitException extends FailedPollOperationException {}
class FailedWatcherModificationException extends FailedPollOperationException {}
interface Handle {}
class HandleAlreadyWatchedException extends PollException {}
class InactiveWatcherException extends PollException {}
class InvalidHandleException extends PollException {}
class PollException extends \Io\IoException {}
class Watcher {}
}
namespace LDAP {
class Connection {}
class Result {}
class ResultEntry {}
}
namespace Odbc {
class Connection {}
class Result {}
}
namespace Openssl {
class OpensslException extends \Exception {}
class Psk {}
class Session {}
}
namespace Pcntl {
class QosClass {}
}
namespace Pdo {
class Dblib extends \PDO {}
class Firebird extends \PDO {function getApiVersion();}
class Mysql extends \PDO {function getWarningCount();}
class Odbc extends \PDO {}
class Pgsql extends \PDO {function escapeIdentifier(); function copyFromArray(); function copyFromFile(); function copyToArray(); function copyToFile(); function lobCreate(); function lobOpen(); function lobUnlink(); function getNotify(); function getPid(); function setNoticeCallback();}
class Sqlite extends \PDO {function createAggregate(); function createCollation(); function createFunction(); function loadExtension(); function openBlob(); function setAuthorizer();}
}
namespace PgSql {
class Connection {}
class Lob {}
class Result {}
}
namespace Random {
class BrokenRandomEngineError extends RandomError {}
interface CryptoSafeEngine extends Engine {}
interface Engine {function generate();}
class IntervalBoundary {}
class RandomError extends \Error {}
class RandomException extends \Exception {}
class Randomizer {}
}
namespace Random\Engine {
class Mt19937 implements \Random\Engine {}
class PcgOneseq128XslRr64 implements \Random\Engine {}
class Secure implements \Random\CryptoSafeEngine {}
class Xoshiro256StarStar implements \Random\Engine {}
}
namespace Snmp {
class Mib {}
class OidOutput {}
class Output {}
class StringOutput {}
}
namespace Soap {
class Sdl {}
class Url {}
}
namespace Time {
class Duration {}
class TimeException extends \Exception {}
}
namespace Uri {
class InvalidUriException extends \Uri\UriException {}
class UriComparisonMode {}
class UriError extends \Error {}
class UriException extends \Exception {}
}
namespace Uri\Rfc3986 {
class Uri {}
class UriBuilder {}
class UriHostType {}
class UriType {}
}
namespace Uri\WhatWg {
class InvalidUrlException extends \Uri\InvalidUriException {}
class Url {}
class UrlBuilder {}
class UrlHostType {}
class UrlPercentEncodingMode {}
class UrlValidationError {}
class UrlValidationErrorType {}
}
