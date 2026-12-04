<?php

declare(strict_types=1);

namespace DoctrineMigrations;

final class Version20260101000001
{
    public function up(): void
    {
        $this->addSql('CREATE TABLE articles (id INT NOT NULL, title VARCHAR(255) NOT NULL, PRIMARY KEY(id))');
    }
}
