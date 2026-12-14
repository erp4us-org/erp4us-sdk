use erp4us_documents::{
    Client, Error as DocumentsError, HeaderValue, MailExtraction, Peer, Version,
};
use erp4us_owner_http::Uuid;
use erp4us_procurement::{
    AsyncClient, AsyncScopedTransport, ConfirmationCommand, ConfirmationOutcome,
    ConfirmationResolution, Error, FieldStatus, MailSource, OwnerError, PurchaseLineKey, ReadError,
    Scope,
};

pub struct Fixture<'a> {
    pub plan_id: Uuid,
    pub line: PurchaseLineKey,
    pub scope: Scope,
    pub foreign_scopes: [Scope; 2],
    pub buying: &'a Peer,
    pub author: &'a HeaderValue,
    pub reader: &'a HeaderValue,
}

impl Fixture<'_> {
    pub async fn check(
        &self,
        documents: &Client<'_>,
        blind: &Client<'_>,
        versions: &[Version; 2],
    ) -> Result<(), Box<dyn std::error::Error>> {
        let [eml, msg] = versions;
        let order = self.line.purchase_order_id;
        let evidence = documents.purchase_order_mail_evidence(eml, order).await?;
        let evidence = evidence.evidence();
        let MailExtraction::TextAvailable(extracted) = &evidence.extraction else {
            return Err("expected inline EML evidence from the original version".into());
        };
        assert_eq!(evidence.version.get(), 1);
        assert_eq!(evidence.sha256, eml.evidence().sha256);
        assert_eq!(extracted.mime_part.get(), 2);
        let text = extracted.as_str();
        assert_eq!(
            text,
            format!(
                "Supplier: SDK-PARTNER\r\nPurchase order: {order}\r\nLine: {}\r\nQuantity: 2 EA\r\nDelivery date: 2027-03-17",
                self.line.purchase_line_id,
            )
        );
        let unsupported = documents.purchase_order_mail_evidence(msg, order).await?;
        assert_eq!(
            unsupported.evidence().extraction,
            MailExtraction::UnsupportedMsg
        );
        assert_eq!(unsupported.evidence().version.get(), 2);
        assert_eq!(
            documents
                .purchase_order_mail_evidence(eml, Uuid::from_u128(91))
                .await,
            Err(DocumentsError::OwnerStatus(404))
        );
        assert_eq!(
            blind.purchase_order_mail_evidence(eml, order).await,
            Err(DocumentsError::OwnerStatus(404))
        );

        let buying = self.buying;
        let client = |token, scope| {
            AsyncClient::with_transport(AsyncScopedTransport::new(
                scope,
                move |scope, request, max| buying.send(token, scope, request, max, &[200, 201]),
            ))
        };
        let reader = client(self.reader, self.scope);
        let author = client(self.author, self.scope);
        let plan = self.plan_id;
        let preview = reader
            .preview_supplier_confirmation(plan, order, text)
            .await?;
        let initial = preview
            .current_confirmation
            .ok_or("missing matched state")?;
        assert_eq!(initial.revision, 0);
        assert_eq!(initial.confirmed_delivery_date, None);
        assert_eq!(initial.requested_delivery, None);
        let ConfirmationResolution::Matched {
            line,
            quantity_differs,
        } = preview.review.resolution
        else {
            return Err("expected the issued line to match".into());
        };
        assert_eq!(line.key(), self.line);
        assert_eq!(quantity_differs, Some(false));
        let field = preview.review.extracted.proposed_delivery_date;
        assert_eq!(field.status, FieldStatus::Extracted);
        assert_eq!(field.source_lines, [5]);
        let proposed = field.value.ok_or("missing proposed date")?;
        assert_eq!(proposed, "2027-03-17".parse()?);

        let ambiguous = format!("{text}\r\nDelivery date: 2027-03-18");
        let review = reader
            .preview_supplier_confirmation(plan, order, &ambiguous)
            .await?;
        let date = review.review.extracted.proposed_delivery_date;
        assert_eq!(date.status, FieldStatus::Ambiguous);
        assert_eq!(date.value, None);
        assert_eq!(date.source_lines, [5, 6]);
        assert_eq!(review.current_confirmation.as_ref(), Some(&initial));
        assert!(matches!(
            reader
                .preview_supplier_confirmation(plan, Uuid::from_u128(91), text)
                .await,
            Err(Error::Read(ReadError::TargetMismatch))
        ));

        let source = MailSource {
            document_id: evidence.document_id,
            version: evidence.version,
            sha256: evidence.sha256.as_str().into(),
            mime_part: extracted.mime_part,
        };
        let target = self.line;
        let command = ConfirmationCommand {
            command_id: Uuid::from_u128(101),
            expected_revision: initial.revision,
            supplier_id: line.supplier.id,
            supplier_code: line.supplier.code,
            confirmed_pieces: line.ordered_pieces,
            confirmed_delivery_date: proposed,
            source_excerpt: text.into(),
            mail_source: Some(source.clone()),
        };
        assert!(matches!(
            reader
                .apply_supplier_confirmation(plan, target, &command)
                .await,
            Err(Error::Read(ReadError::Owner(OwnerError::Forbidden)))
        ));
        for scope in self.foreign_scopes {
            let foreign = client(self.author, scope);
            assert!(matches!(
                foreign
                    .preview_supplier_confirmation(plan, order, text)
                    .await,
                Err(Error::Read(ReadError::Owner(OwnerError::NotFound)))
            ));
            assert!(matches!(
                foreign
                    .apply_supplier_confirmation(plan, target, &command)
                    .await,
                Err(Error::Read(ReadError::Owner(OwnerError::NotFound)))
            ));
        }
        let mismatched = ConfirmationCommand {
            mail_source: Some(MailSource {
                sha256: "0".repeat(64),
                ..source
            }),
            ..command.clone()
        };
        assert!(matches!(
            author
                .apply_supplier_confirmation(plan, target, &mismatched)
                .await,
            Err(Error::Read(ReadError::Owner(OwnerError::Conflict)))
        ));
        assert_eq!(
            reader
                .preview_supplier_confirmation(plan, order, text)
                .await?
                .current_confirmation,
            Some(initial),
        );
        let ConfirmationOutcome::Created(applied) = author
            .apply_supplier_confirmation(plan, target, &command)
            .await?
        else {
            return Err("expected a fresh confirmation".into());
        };
        assert_eq!(applied.revision, 1);
        assert_eq!(applied.confirmed_delivery_date, proposed);
        assert_eq!(applied.mail_source, command.mail_source);
        let stale = ConfirmationCommand {
            command_id: Uuid::from_u128(102),
            ..command.clone()
        };
        assert!(matches!(
            author
                .apply_supplier_confirmation(plan, target, &stale)
                .await,
            Err(Error::Read(ReadError::Owner(OwnerError::Conflict)))
        ));

        let corrected = ConfirmationCommand {
            command_id: Uuid::from_u128(103),
            expected_revision: applied.revision,
            confirmed_delivery_date: "2027-03-18".parse()?,
            source_excerpt: text.replace("2027-03-17", "2027-03-18"),
            mail_source: None,
            ..command.clone()
        };
        let ConfirmationOutcome::Created(manual) = author
            .apply_supplier_confirmation(plan, target, &corrected)
            .await?
        else {
            return Err("expected a fresh manual confirmation".into());
        };
        assert_eq!(manual.revision, 2);
        assert_eq!(manual.previous_confirmed_delivery_date, Some(proposed));
        assert_eq!(manual.mail_source, None);
        assert_eq!(
            author
                .apply_supplier_confirmation(plan, target, &command)
                .await?,
            ConfirmationOutcome::Replayed(applied),
        );
        let latest = reader
            .preview_supplier_confirmation(plan, order, text)
            .await?
            .current_confirmation
            .ok_or("missing current confirmation")?;
        assert_eq!(latest.revision, 2);
        assert_eq!(
            latest.confirmed_delivery_date,
            Some(corrected.confirmed_delivery_date)
        );
        println!(
            "Typed immutable EML review, scope denials, explicit confirmation, stale conflict and original replay passed"
        );
        Ok(())
    }
}
