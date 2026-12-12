<?xml version="1.0" encoding="UTF-8"?>
<!--
  ISO Schematron (libxml2 xmllint-compatible XPath 1.0) enforcing core
  EN 16931-1, XRechnung 3.0 (BR-DE-*), and Peppol BIS Billing 3.0 (PEPPOL-EN16931-*)
  business rules on OASIS UBL 2.1 Invoice and CreditNote documents.
  Official XSLT2 Schematron distributions from ConnectingEurope, OpenPEPPOL,
  and KoSIT are vendored alongside this file in schemas/de/schematron/.
-->
<schema xmlns="http://purl.oclc.org/dsdl/schematron" schemaVersion="EN16931-XRechnung3.0-PeppolBIS3.0">
  <title>EN 16931 / XRechnung 3.0 / Peppol BIS 3.0 UBL 2.1 Core Business Rules</title>
  <ns prefix="ubl" uri="urn:oasis:names:specification:ubl:schema:xsd:Invoice-2"/>
  <ns prefix="cn" uri="urn:oasis:names:specification:ubl:schema:xsd:CreditNote-2"/>
  <ns prefix="cac" uri="urn:oasis:names:specification:ubl:schema:xsd:CommonAggregateComponents-2"/>
  <ns prefix="cbc" uri="urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2"/>

  <pattern id="EN16931-Header">
    <rule context="/ubl:Invoice | /cn:CreditNote">
      <assert id="BR-01" test="string-length(normalize-space(cbc:CustomizationID)) &gt; 0">[BR-01] An Invoice shall have a Specification identifier (BT-24 / cbc:CustomizationID).</assert>
      <assert id="BR-02" test="string-length(normalize-space(cbc:ID)) &gt; 0">[BR-02] An Invoice shall have an Invoice number (BT-1 / cbc:ID).</assert>
      <assert id="BR-03" test="string-length(normalize-space(cbc:IssueDate)) = 10">[BR-03] An Invoice shall have an Invoice issue date in YYYY-MM-DD format (BT-2 / cbc:IssueDate).</assert>
      <assert id="BR-04" test="string-length(normalize-space(cbc:InvoiceTypeCode | cbc:CreditNoteTypeCode)) &gt; 0">[BR-04] An Invoice shall have an Invoice type code (BT-3).</assert>
      <assert id="BR-05" test="string-length(normalize-space(cbc:DocumentCurrencyCode)) = 3">[BR-05] An Invoice shall have an ISO 4217 Invoice currency code (BT-5 / cbc:DocumentCurrencyCode).</assert>
      <assert id="BR-06" test="string-length(normalize-space(cac:AccountingSupplierParty/cac:Party/cac:PartyLegalEntity/cbc:RegistrationName)) &gt; 0">[BR-06] An Invoice shall contain the Seller name (BT-27).</assert>
      <assert id="BR-07" test="string-length(normalize-space(cac:AccountingCustomerParty/cac:Party/cac:PartyLegalEntity/cbc:RegistrationName)) &gt; 0">[BR-07] An Invoice shall contain the Buyer name (BT-44).</assert>
      <assert id="BR-08" test="count(cac:AccountingSupplierParty/cac:Party/cac:PostalAddress) = 1">[BR-08] An Invoice shall contain the Seller postal address (BG-5).</assert>
      <assert id="BR-09" test="string-length(normalize-space(cac:AccountingSupplierParty/cac:Party/cac:PostalAddress/cac:Country/cbc:IdentificationCode)) = 2">[BR-09] The Seller postal address shall contain a 2-letter Seller country code (BT-40).</assert>
      <assert id="BR-10" test="count(cac:AccountingCustomerParty/cac:Party/cac:PostalAddress) = 1">[BR-10] An Invoice shall contain the Buyer postal address (BG-8).</assert>
      <assert id="BR-11" test="string-length(normalize-space(cac:AccountingCustomerParty/cac:Party/cac:PostalAddress/cac:Country/cbc:IdentificationCode)) = 2">[BR-11] The Buyer postal address shall contain a 2-letter Buyer country code (BT-55).</assert>
      <assert id="BR-12" test="count(cac:LegalMonetaryTotal/cbc:LineExtensionAmount) = 1">[BR-12] An Invoice shall have the Sum of Invoice line net amount (BT-106).</assert>
      <assert id="BR-13" test="count(cac:LegalMonetaryTotal/cbc:TaxExclusiveAmount) = 1">[BR-13] An Invoice shall have the Invoice total amount without VAT (BT-109).</assert>
      <assert id="BR-14" test="count(cac:LegalMonetaryTotal/cbc:TaxInclusiveAmount) = 1">[BR-14] An Invoice shall have the Invoice total amount with VAT (BT-112).</assert>
      <assert id="BR-15" test="count(cac:LegalMonetaryTotal/cbc:PayableAmount) = 1">[BR-15] An Invoice shall have the Amount due for payment (BT-115).</assert>
      <assert id="BR-16" test="count(cac:InvoiceLine | cac:CreditNoteLine) &gt;= 1">[BR-16] An Invoice shall have at least one Invoice line (BG-25).</assert>
      <assert id="BR-53" test="count(cac:TaxTotal) &gt;= 1 and count(cac:TaxTotal/cac:TaxSubtotal) &gt;= 1">[BR-53] An Invoice shall contain at least one VAT breakdown group (BG-23).</assert>
      <assert id="PEPPOL-EN16931-R010" test="string-length(normalize-space(cac:AccountingCustomerParty/cac:Party/cbc:EndpointID)) &gt; 0 and string-length(normalize-space(cac:AccountingCustomerParty/cac:Party/cbc:EndpointID/@schemeID)) &gt; 0">[PEPPOL-EN16931-R010] Buyer electronic address (BT-49) with schemeID MUST be provided.</assert>
      <assert id="PEPPOL-EN16931-R020" test="string-length(normalize-space(cac:AccountingSupplierParty/cac:Party/cbc:EndpointID)) &gt; 0 and string-length(normalize-space(cac:AccountingSupplierParty/cac:Party/cbc:EndpointID/@schemeID)) &gt; 0">[PEPPOL-EN16931-R020] Seller electronic address (BT-34) with schemeID MUST be provided.</assert>
      <assert id="BR-DE-1" test="not(contains(cbc:CustomizationID, 'xrechnung')) or count(cac:PaymentMeans) &gt;= 1">[BR-DE-1] XRechnung requires Payment instructions (BG-16 / cac:PaymentMeans).</assert>
      <assert id="BR-DE-2" test="not(contains(cbc:CustomizationID, 'xrechnung')) or (string-length(normalize-space(cac:AccountingSupplierParty/cac:Party/cac:Contact/cbc:Name)) &gt; 0 and string-length(normalize-space(cac:AccountingSupplierParty/cac:Party/cac:Contact/cbc:ElectronicMail)) &gt; 0)">[BR-DE-2] XRechnung requires Seller contact name and electronic mail (BG-6).</assert>
      <assert id="BR-DE-3" test="not(contains(cbc:CustomizationID, 'xrechnung')) or (string-length(normalize-space(cac:AccountingSupplierParty/cac:Party/cac:PostalAddress/cbc:CityName)) &gt; 0 and string-length(normalize-space(cac:AccountingSupplierParty/cac:Party/cac:PostalAddress/cbc:PostalZone)) &gt; 0)">[BR-DE-3/4] XRechnung requires Seller city and postal code.</assert>
      <assert id="BR-DE-8" test="not(contains(cbc:CustomizationID, 'xrechnung')) or (string-length(normalize-space(cac:AccountingCustomerParty/cac:Party/cac:PostalAddress/cbc:CityName)) &gt; 0 and string-length(normalize-space(cac:AccountingCustomerParty/cac:Party/cac:PostalAddress/cbc:PostalZone)) &gt; 0)">[BR-DE-8/9] XRechnung requires Buyer city and postal code.</assert>
      <assert id="BR-DE-15" test="not(contains(cbc:CustomizationID, 'xrechnung')) or string-length(normalize-space(cbc:BuyerReference)) &gt; 0">[BR-DE-15] XRechnung requires Buyer Reference / Leitweg-ID (BT-10 / cbc:BuyerReference).</assert>
    </rule>
  </pattern>

  <pattern id="EN16931-Lines">
    <rule context="cac:InvoiceLine | cac:CreditNoteLine">
      <assert id="BR-21" test="string-length(normalize-space(cbc:ID)) &gt; 0">[BR-21] Each Invoice line shall have an Invoice line identifier (BT-126).</assert>
      <assert id="BR-22" test="count(cbc:InvoicedQuantity | cbc:CreditedQuantity) = 1 and string-length(normalize-space((cbc:InvoicedQuantity | cbc:CreditedQuantity)/@unitCode)) &gt; 0">[BR-22/23] Each Invoice line shall have an Invoiced quantity (BT-129) and unit of measure code (BT-130).</assert>
      <assert id="BR-24" test="count(cbc:LineExtensionAmount) = 1">[BR-24] Each Invoice line shall have an Invoice line net amount (BT-131).</assert>
      <assert id="BR-25" test="string-length(normalize-space(cac:Item/cbc:Name)) &gt; 0">[BR-25] Each Invoice line shall contain the Item name (BT-153).</assert>
      <assert id="BR-26" test="count(cac:Price/cbc:PriceAmount) = 1">[BR-26] Each Invoice line shall contain the Item net price (BT-146).</assert>
      <assert id="BR-CO-04" test="string-length(normalize-space(cac:Item/cac:ClassifiedTaxCategory/cbc:ID)) &gt; 0">[BR-CO-04] Each Invoice line shall be categorized with an Invoiced item VAT category code (BT-151).</assert>
      <assert id="BR-O-06" test="not(normalize-space(cac:Item/cac:ClassifiedTaxCategory/cbc:ID) = 'O') or count(cac:Item/cac:ClassifiedTaxCategory/cbc:Percent) = 0">[BR-O-06] Not subject to VAT (O) Invoice line MUST NOT contain VAT category rate (cbc:Percent).</assert>
    </rule>
  </pattern>

  <pattern id="EN16931-TaxCategories">
    <rule context="cac:TaxSubtotal">
      <assert id="BR-S-02" test="not(normalize-space(cac:TaxCategory/cbc:ID) = 'S') or string-length(normalize-space(/ubl:Invoice/cac:AccountingSupplierParty/cac:Party/cac:PartyTaxScheme/cbc:CompanyID | /cn:CreditNote/cac:AccountingSupplierParty/cac:Party/cac:PartyTaxScheme/cbc:CompanyID)) &gt; 0">[BR-S-02] Standard rated (S) invoice MUST contain Seller VAT identifier (BT-31).</assert>
      <assert id="BR-S-05" test="not(normalize-space(cac:TaxCategory/cbc:ID) = 'S') or (count(cac:TaxCategory/cbc:Percent) = 1 and number(cac:TaxCategory/cbc:Percent) &gt; 0)">[BR-S-05] Standard rated (S) VAT category rate MUST be present and greater than zero.</assert>
      <assert id="BR-Z-05" test="not(normalize-space(cac:TaxCategory/cbc:ID) = 'Z') or (count(cac:TaxCategory/cbc:Percent) = 1 and number(cac:TaxCategory/cbc:Percent) = 0)">[BR-Z-05] Zero rated (Z) VAT category rate MUST be present and equal to 0.</assert>
      <assert id="BR-Z-09" test="not(normalize-space(cac:TaxCategory/cbc:ID) = 'Z') or number(cbc:TaxAmount) = 0">[BR-Z-09] Zero rated (Z) VAT category tax amount MUST be 0.</assert>
      <assert id="BR-E-05" test="not(normalize-space(cac:TaxCategory/cbc:ID) = 'E') or (count(cac:TaxCategory/cbc:Percent) = 1 and number(cac:TaxCategory/cbc:Percent) = 0)">[BR-E-05] Exempt from VAT (E) VAT category rate MUST be present and equal to 0.</assert>
      <assert id="BR-E-09" test="not(normalize-space(cac:TaxCategory/cbc:ID) = 'E') or number(cbc:TaxAmount) = 0">[BR-E-09] Exempt from VAT (E) VAT category tax amount MUST be 0.</assert>
      <assert id="BR-E-10" test="not(normalize-space(cac:TaxCategory/cbc:ID) = 'E') or (string-length(normalize-space(cac:TaxCategory/cbc:TaxExemptionReason)) &gt; 0 or string-length(normalize-space(cac:TaxCategory/cbc:TaxExemptionReasonCode)) &gt; 0)">[BR-E-10] Exempt from VAT (E) VAT breakdown MUST state VAT exemption reason or reason code.</assert>
      <assert id="BR-AE-02" test="not(normalize-space(cac:TaxCategory/cbc:ID) = 'AE') or string-length(normalize-space(/ubl:Invoice/cac:AccountingSupplierParty/cac:Party/cac:PartyTaxScheme/cbc:CompanyID | /cn:CreditNote/cac:AccountingSupplierParty/cac:Party/cac:PartyTaxScheme/cbc:CompanyID)) &gt; 0">[BR-AE-02] Reverse charge (AE) invoice MUST contain Seller VAT identifier (BT-31).</assert>
      <assert id="BR-AE-03" test="not(normalize-space(cac:TaxCategory/cbc:ID) = 'AE') or string-length(normalize-space(/ubl:Invoice/cac:AccountingCustomerParty/cac:Party/cac:PartyTaxScheme/cbc:CompanyID | /cn:CreditNote/cac:AccountingCustomerParty/cac:Party/cac:PartyTaxScheme/cbc:CompanyID)) &gt; 0">[BR-AE-03] Reverse charge (AE) invoice MUST contain Buyer VAT identifier (BT-48).</assert>
      <assert id="BR-AE-05" test="not(normalize-space(cac:TaxCategory/cbc:ID) = 'AE') or (count(cac:TaxCategory/cbc:Percent) = 1 and number(cac:TaxCategory/cbc:Percent) = 0)">[BR-AE-05] Reverse charge (AE) VAT category rate MUST be present and equal to 0.</assert>
      <assert id="BR-AE-09" test="not(normalize-space(cac:TaxCategory/cbc:ID) = 'AE') or number(cbc:TaxAmount) = 0">[BR-AE-09] Reverse charge (AE) VAT category tax amount MUST be 0.</assert>
      <assert id="BR-AE-10" test="not(normalize-space(cac:TaxCategory/cbc:ID) = 'AE') or (string-length(normalize-space(cac:TaxCategory/cbc:TaxExemptionReason)) &gt; 0 or string-length(normalize-space(cac:TaxCategory/cbc:TaxExemptionReasonCode)) &gt; 0)">[BR-AE-10] Reverse charge (AE) VAT breakdown MUST state VAT exemption reason or reason code.</assert>
      <assert id="BR-K-05" test="not(normalize-space(cac:TaxCategory/cbc:ID) = 'K') or (count(cac:TaxCategory/cbc:Percent) = 1 and number(cac:TaxCategory/cbc:Percent) = 0)">[BR-K-05] Intra-community supply (K) VAT category rate MUST be present and equal to 0.</assert>
      <assert id="BR-K-09" test="not(normalize-space(cac:TaxCategory/cbc:ID) = 'K') or number(cbc:TaxAmount) = 0">[BR-K-09] Intra-community supply (K) VAT category tax amount MUST be 0.</assert>
      <assert id="BR-G-05" test="not(normalize-space(cac:TaxCategory/cbc:ID) = 'G') or (count(cac:TaxCategory/cbc:Percent) = 1 and number(cac:TaxCategory/cbc:Percent) = 0)">[BR-G-05] Export outside EU (G) VAT category rate MUST be present and equal to 0.</assert>
      <assert id="BR-G-09" test="not(normalize-space(cac:TaxCategory/cbc:ID) = 'G') or number(cbc:TaxAmount) = 0">[BR-G-09] Export outside EU (G) VAT category tax amount MUST be 0.</assert>
      <assert id="BR-G-10" test="not(normalize-space(cac:TaxCategory/cbc:ID) = 'G') or (string-length(normalize-space(cac:TaxCategory/cbc:TaxExemptionReason)) &gt; 0 or string-length(normalize-space(cac:TaxCategory/cbc:TaxExemptionReasonCode)) &gt; 0)">[BR-G-10] Export outside EU (G) VAT breakdown MUST state VAT exemption reason or reason code.</assert>
      <assert id="BR-O-05" test="not(normalize-space(cac:TaxCategory/cbc:ID) = 'O') or count(cac:TaxCategory/cbc:Percent) = 0">[BR-O-05] Not subject to VAT (O) VAT breakdown MUST NOT contain VAT category rate (cbc:Percent).</assert>
      <assert id="BR-O-09" test="not(normalize-space(cac:TaxCategory/cbc:ID) = 'O') or number(cbc:TaxAmount) = 0">[BR-O-09] Not subject to VAT (O) VAT category tax amount MUST be 0.</assert>
      <assert id="BR-O-10" test="not(normalize-space(cac:TaxCategory/cbc:ID) = 'O') or (string-length(normalize-space(cac:TaxCategory/cbc:TaxExemptionReason)) &gt; 0 or string-length(normalize-space(cac:TaxCategory/cbc:TaxExemptionReasonCode)) &gt; 0)">[BR-O-10] Not subject to VAT (O) VAT breakdown MUST state VAT exemption reason or reason code.</assert>
      <assert id="PEPPOL-EN16931-P0104" test="not(translate(normalize-space(cac:TaxCategory/cbc:TaxExemptionReasonCode), 'abcdefghijklmnopqrstuvwxyz', 'ABCDEFGHIJKLMNOPQRSTUVWXYZ') = 'VATEX-EU-G') or normalize-space(cac:TaxCategory/cbc:ID) = 'G'">[PEPPOL-EN16931-P0104] Tax Category G MUST be used when exemption reason code is VATEX-EU-G.</assert>
      <assert id="PEPPOL-EN16931-P0105" test="not(translate(normalize-space(cac:TaxCategory/cbc:TaxExemptionReasonCode), 'abcdefghijklmnopqrstuvwxyz', 'ABCDEFGHIJKLMNOPQRSTUVWXYZ') = 'VATEX-EU-O') or normalize-space(cac:TaxCategory/cbc:ID) = 'O'">[PEPPOL-EN16931-P0105] Tax Category O MUST be used when exemption reason code is VATEX-EU-O.</assert>
      <assert id="PEPPOL-EN16931-P0106" test="not(translate(normalize-space(cac:TaxCategory/cbc:TaxExemptionReasonCode), 'abcdefghijklmnopqrstuvwxyz', 'ABCDEFGHIJKLMNOPQRSTUVWXYZ') = 'VATEX-EU-IC') or normalize-space(cac:TaxCategory/cbc:ID) = 'K'">[PEPPOL-EN16931-P0106] Tax Category K MUST be used when exemption reason code is VATEX-EU-IC.</assert>
      <assert id="PEPPOL-EN16931-P0107" test="not(translate(normalize-space(cac:TaxCategory/cbc:TaxExemptionReasonCode), 'abcdefghijklmnopqrstuvwxyz', 'ABCDEFGHIJKLMNOPQRSTUVWXYZ') = 'VATEX-EU-AE') or normalize-space(cac:TaxCategory/cbc:ID) = 'AE'">[PEPPOL-EN16931-P0107] Tax Category AE MUST be used when exemption reason code is VATEX-EU-AE.</assert>
    </rule>
  </pattern>
</schema>
